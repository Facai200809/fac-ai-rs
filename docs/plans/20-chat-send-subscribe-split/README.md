# 计划 20：Chat 发送与订阅拆分（POST /chat + GET /chat/stream）

> **决策依据**：[ADR-026](../../../decisions/026-chat-send-subscribe-split.md)（状态 Accepted，含 2026-08-16 用户拍板定稿）
>
> **目标**：将 POST /chat 从「触发 + SSE 流」一体改造为**纯触发**（返回 JSON 受理响应），新增独立的 **GET /chat/stream** SSE 订阅端点（conversation_id 必填、归属校验同 POST、订阅建立即推 RAW 就绪确认、run 终态后关流、移除 idle 假 RUN_ERROR）。流式定位为体验增强，前端负责连接/重连/时序；后端交付边界 = 接口形态与事件透传正确性。
>
> **验证命令**：
> ```bash
> cargo test --lib                                # 单元测试全绿（含新增就绪事件 / 受理 DTO 断言）
> cargo test --lib -- integration::chat_sse_smoke --ignored --nocapture   # 真库冒烟（活体 PG + Redis）
> cargo run -- gen-doc -o /tmp/openapi.yaml       # 离线 OpenAPI 生成，检查 /chat 与 /chat/stream 条目
> # 手工时序验收（curl，见步骤 07）
> ```

---

## 方案合理性确认（对照 ADR-026 逐一验证）

> 用户要求「看看已有方案合不合理」。本计划在动手前先对 ADR-026 的每个决策做了代码侧验证，结论：**方案合理、可落地，且改动面如 ADR 所述收敛在 gateway**。

| ADR-026 决策 | 代码侧验证结论 |
|------|------|
| 决策 1：POST /chat 纯触发（JSON 受理） | ✅ 可行。`chat_run` 现有「解析 → 归属校验 → job_type → 状态校验 → 提取 → 入队」链路全部保留，仅把末尾「返回 SSE」替换为「返回 JSON 受理响应」，`extract_input_text` / `build_extra` 零改动 |
| 决策 2：GET /chat/stream 桥接复用 | ✅ 可行。`create_agui_sse_stream(redis_url, conversation_id)` 签名**无需改变**，仅内部增强（就绪注入 + 移除 idle 兜底），GET handler 直接复用 |
| 决策 3：conversation_id 必填、不隐式建会话 | ✅ 可行。`POST /conversation/create` 已存在且归属由 JWT 填充（ADR-016），订阅端点零新表零新迁移，无副作用可重入 |
| 决策 4：RAW 就绪确认（用户拍板保留） | ✅ 可行。`AguiEvent::Raw` 已在 `shared/schema/agui.rs`（ADR-007/013 既有用例），直接复用，零新 wire 类型，满足 ADR-012 零私有扩展 |
| 决策 5：移除 idle 假 RUN_ERROR | ✅ 可行。`SSE_IDLE_TIMEOUT` 仅存在于 `gateway/service/sse.rs` 一处，删除后 keep-alive（15s）继续保活；worker 感知职责回归 POST 受理响应 |
| 决策 6：前端适配（@ag-ui/client 不迁就） | ✅ 后端不承担。接口形态按本计划交付，前端时序/重连/展示为前端职责，仅同步 `docs/external/frontend-integration-guide.md` |

**排除范围**（ADR-026 明确不做）：断连窗口事件**不补发**（无回放，正确性由 DB + REST 拉取兜底）；`worker` / `redis` 通道 / AG-UI wire 格式 / `agent` 层**零改动**；无新表 / 新迁移 / 新配置项。

---

## 架构总览

改动全部落在 **gateway HTTP 接口层** 与 **shared/schema 基础类型**：

```
src/
├── shared/
│   └── schema/
│       ├── chat.rs     ← 新增 ChatAcceptResponse（POST /chat 受理响应）、ChatStreamQuery（GET 查询参数）
│       └── agui.rs     ← 新增 SUBSCRIPTION_READY_EVENT_TYPE 常量 + subscription_ready_raw()（就绪事件构造）
├── gateway/
│   ├── service/
│   │   └── sse.rs      ← bridge 增强：订阅建立即注入 RAW 就绪事件；移除 idle 超时假 RUN_ERROR（keep-alive 保留）
│   ├── handler/
│   │   └── business/
│   │       └── chat.rs ← chat_run 改纯触发（返回 Json<ChatAcceptResponse>）；新增 chat_stream（GET 订阅）；
│   │                     抽取 validate_conversation_ownership 归属校验 helper（POST/GET 共用）
│   └── router.rs       ← 注册 GET /chat/stream；ChatOpenApi 存根同步（POST 响应形态 + 新增 /chat/stream 条目）
└── test/
    ├── unit/
    │   ├── agui_schema.rs   ← 新增 subscription_ready_raw 序列化断言
    │   ├── chat_handler.rs  ← 新增 ChatAcceptResponse 序列化断言（既有 helper 测试保留）
    │   └── sse_bridge.rs    ← is_terminal 测试保留（终态检测逻辑不变）
    └── integration/
        └── chat_sse_smoke.rs ← 冒烟覆盖说明更新（redis 链路不变 + 就绪事件覆盖归口）

spec/
└── api-contract.md       ← §5 /chat 章节整体改写、§6 雪花 ID 例外说明更新、§8 OpenAPI 说明更新（经 /facai-contract）

docs/external/
└── frontend-integration-guide.md ← 重写：create → 订阅（RAW 就绪）→ 发送时序链、断连重订阅、@ag-ui/client 适配结论
```

---

## 步骤索引

| 步骤 | 文件 | 内容摘要 | 依赖 |
|:----:|------|---------|:----:|
| 01 | [01-basic-types.md](./01-basic-types.md) | shared/schema 基础类型：ChatAcceptResponse / ChatStreamQuery / 就绪事件常量与构造函数 | 无 |
| 02 | [02-sse-bridge.md](./02-sse-bridge.md) | gateway/service/sse.rs：订阅建立注入 RAW 就绪事件；移除 idle 超时假 RUN_ERROR | 01 |
| 03 | [03-post-chat-trigger.md](./03-post-chat-trigger.md) | POST /chat 改纯触发（返回 Json 受理响应）；抽取 validate_conversation_ownership | 01 |
| 04 | [04-get-chat-stream.md](./04-get-chat-stream.md) | 新增 GET /chat/stream 订阅端点（Query 解析 + 归属校验 + bridge） | 01, 02, 03 |
| 05 | [05-router-openapi.md](./05-router-openapi.md) | 路由注册 GET /chat/stream；ChatOpenApi 存根同步（POST 响应形态 + 新增条目） | 03, 04 |
| 06 | [06-tests.md](./06-tests.md) | 单元测试（就绪事件 / 受理 DTO 序列化）+ 集成冒烟说明更新 | 01-05 |
| 07 | [07-contract-sync-verify.md](./07-contract-sync-verify.md) | spec/api-contract.md 改写 + 前端对接文档重写 + 端到端验收 | 01-06 |

---

## 依赖关系图

```
步骤 01（shared/schema 基础类型）
   │
   ├──► 步骤 02（SSE bridge 增强）──┐
   │                                │
   └──► 步骤 03（POST /chat 纯触发）├──► 步骤 05（路由 + OpenAPI）
             │                      │          │
             └──► 步骤 04（GET /chat/stream 订阅）┘
                      │
                 步骤 06（测试）◄── 步骤 01-05
                      │
                 步骤 07（契约同步 + 验收）
```

- **步骤 02 与步骤 03 可并行**：都只依赖步骤 01，分别改 sse.rs 与 chat.rs，无文件冲突。
- **步骤 04 依赖 02 + 03**：复用步骤 02 的 bridge 与步骤 03 抽取的归属校验 helper。
- **步骤 05 依赖 03 + 04**：路由与 OpenAPI 需两个 handler 均已存在。
- 步骤 06、07 依次汇聚。

---

## 约定

- **依赖方向**：改动仅涉及 `gateway → shared` 与 `shared` 内部，`use crate::` 方向不变，无越界（ARCHITECTURE.md §3）
- **import 风格**：跨模块绝对路径 `use crate::shared::schema::chat::{ChatAcceptResponse, ChatStreamQuery};`、`use crate::shared::schema::agui::subscription_ready_raw;`
- **命名规范**：Rust 字段 snake_case，wire/JSON 字段 camelCase（serde 映射）；查询参数沿用项目 snake_case 风格（对齐 `/message/list` 的 `conversation_id` 过滤）
- **雪花 ID**：响应 DTO 中 `conversation_id` / `job_id` 经 `serialize_snowflake_id` 序列化为 **string**（ADR-015 红线）；请求/查询侧用 String 接收再 parse
- **wire 事件命名集中**：就绪事件 type 常量定义在 `shared/schema/agui.rs`（coding-rule §13.1），禁止散落 gateway
- **注释语言**：中文 doc comment，公开函数带 `///`
- **测试归口**：单测放 `src/test/unit/`，集成放 `src/test/integration/`（test-rule 红线）
- **AG-UI 合规**：就绪确认复用官方 `RAW` 事件（ADR-007/013 既有用例），不新增自创事件 type（ADR-012）
