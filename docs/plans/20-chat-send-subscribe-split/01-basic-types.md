# 步骤 01：shared/schema 基础类型（受理响应 / 订阅查询参数 / 就绪事件）

> 文件：`src/shared/schema/chat.rs`、`src/shared/schema/agui.rs`
> 依赖：无（基础类型层，纯 DTO / 纯函数，叶子模块零 IO）

---

## 目标

为「发送与订阅拆分」补全三个基础类型：POST /chat 的 JSON 受理响应 DTO、GET /chat/stream 的查询参数 DTO、以及订阅就绪确认 RAW 事件的 type 常量与构造函数，使后续 handler 与 bridge 改造有类型可用。

---

## 模块结构

```
src/shared/schema/
├── chat.rs    ← 新增 ChatAcceptResponse（POST /chat 受理响应）、ChatStreamQuery（GET 查询参数）
└── agui.rs    ← 新增 SUBSCRIPTION_READY_EVENT_TYPE 常量 + subscription_ready_raw() 构造函数
```

---

## 核心定义

### 1. chat.rs — ChatAcceptResponse（POST /chat 受理响应）

```rust
/// POST /chat 受理响应——job 入队确认（ADR-026 纯触发语义）
///
/// POST /chat 不再升级为 SSE 流，改为返回本结构：前端据此感知「发送已受理，
/// job 已入队」，可据此做发送侧超时 / 重试；事件订阅走 GET /chat/stream。
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChatAcceptResponse {
    /// 会话 ID（雪花 ID，序列化为 string，ADR-015）
    #[serde(serialize_with = "crate::shared::schema::serde_helpers::serialize_snowflake_id")]
    #[schema(value_type = String)]
    pub conversation_id: i64,
    /// 入队 job ID（雪花 ID，序列化为 string，ADR-015）——前端排障 / 追踪句柄
    #[serde(serialize_with = "crate::shared::schema::serde_helpers::serialize_snowflake_id")]
    #[schema(value_type = String)]
    pub job_id: i64,
    /// 受理状态（恒 "accepted"，表示 job 已入队）
    pub status: String,
    /// 入队任务类型（"run" / "resume"）——前端可据此渲染发送侧反馈
    pub job_type: String,
}
```

序列化示例：

```json
{ "conversationId": "7493858466738606083", "jobId": "7493858466738606112", "status": "accepted", "jobType": "run" }
```

### 2. chat.rs — ChatStreamQuery（GET /chat/stream 查询参数）

```rust
/// GET /chat/stream 查询参数（ADR-026）
///
/// conversation_id 必填，不支持下空参隐式建会话——新会话由前端显式调用
/// 既有 POST /conversation/create 创建后，凭返回的 conversation_id 建立订阅。
/// 查询参数沿用项目 snake_case 风格（对齐 /message/list 的 conversation_id 过滤）。
///
/// 必须 derive `IntoParams`（而非仅 `ToSchema`）：步骤 05 的 `#[utoipa::path(params(ChatStreamQuery))]`
/// 在编译期展开为 `<ChatStreamQuery as utoipa::IntoParams>::into_params(...)`，
/// utoipa 5.5.0 不存在 `ToSchema → IntoParams` 的自动实现，缺 derive 会编译失败。
/// 对齐项目既有查询参数模式（`mcp.rs` / `skill.rs` 的 `#[derive(Deserialize, IntoParams)]`）。
#[derive(Debug, Clone, Deserialize, IntoParams, ToSchema)]
pub struct ChatStreamQuery {
    /// 会话 ID（十进制字符串，与 ADR-015 string 序列化一致；handler 内 parse 为 i64）
    pub conversation_id: String,
}
```

### 3. agui.rs — 就绪事件 type 常量与构造函数

```rust
/// 订阅就绪确认事件的内层 type（ADR-026）
///
/// Gateway GET /chat/stream 建立 Redis 订阅后注入的 RAW 事件内层 type，
/// 语义为「订阅已就绪，可 POST /chat 发送」——服务「先订阅后发送」时序，
/// 前端收到此事件后再 POST，确保 run 首事件（RUN_STARTED）不漏收。
///
/// 不使用 CUSTOM 事件（ADR-007 Phase 2 明确不做）与自定义响应头
/// （原生 EventSource 不可读）；RAW 为 AG-UI 标准事件（ADR-013 已有用例）。
pub const SUBSCRIPTION_READY_EVENT_TYPE: &str = "subscription-ready";

/// 构造订阅就绪确认的 RAW 事件（ADR-026）
///
/// wire 形态与 ArtifactSink 产物 RAW 事件一致（`type` 在顶层）：
/// `{ "type": "RAW", "event": { "type": "subscription-ready", "conversationId": "42" }, "source": "gateway" }`
/// `source` 固定 `"gateway"` 标识注入方（区别于 agent 侧 artifact / title 等 source）。
pub fn subscription_ready_raw(conversation_id: i64) -> AguiEvent {
    AguiEvent::Raw {
        event: serde_json::json!({
            "type": SUBSCRIPTION_READY_EVENT_TYPE,
            "conversationId": conversation_id.to_string(),
        }),
        source: Some("gateway".into()),
    }
}
```

> 就绪事件**不携带** `sequence` / `sessionId` / `turn` 扩展字段——它是订阅通道的首事件（先于任何 run 事件），前端按到达顺序消费即可；若强行编 sequence 会与 sink 侧 `AtomicU64::new(0)` 起始序号（RUN_STARTED 为 0）冲突，破坏严格排序器。见设计要点 5。

---

## 调用关系

```
POST /chat handler（步骤 03） ──返回──► ChatAcceptResponse（chat.rs）
GET /chat/stream handler（步骤 04）──解析──► ChatStreamQuery（chat.rs）
SSE bridge（步骤 02） ──注入──► subscription_ready_raw()（agui.rs）──► RAW wire 事件
```

---

## 设计要点

1. **复用决策树结论**：`ChatAcceptResponse` / `ChatStreamQuery` 全局搜索 `src/` 无相近实现（既有 `RunAgentInput` 是 AG-UI 协议输入契约，`Conversation` 是会话资源 DTO，均非「受理响应 / 订阅查询参数」语义）→ **直接新建**；就绪事件复用 `AguiEvent::Raw`（shared 已有实现完全满足）→ **直接复用，零新 wire 类型**。本步骤无需要用户拍板的复用决策。

2. **响应 DTO 放 `chat.rs` 而非 `agui.rs`**：`RunAgentInput` 是 AG-UI 协议输入契约（协议定义），受理响应是 MAS 自有 HTTP 语义（非协议部分，前端只读 conversationId/jobId），归对话模块 DTO（`shared/schema/chat.rs` 与 `Conversation` / `MessageRecord` 同类）。

3. **雪花 ID string 序列化（ADR-015 红线）**：`conversation_id` / `job_id` 为 i64，序列化时经 `serialize_snowflake_id` 输出 string，OpenAPI 标注 `value_type = String`；请求/查询侧用 String 接收再 parse（与 POST `threadId` 的处理模式一致，请求侧仍按字符串解析避免精度问题）。

4. **查询参数 snake_case**：`ChatStreamQuery` 字段名即 URL 参数名（`?conversation_id=xxx`），不套 camelCase rename——项目查询参数一贯 snake_case（`/message/list?conversation_id=`、`.filters(vec!["user_id"])`），与请求体 AG-UI camelCase（`threadId`）明确区分，前端接入成本最低。**注意 `IntoParams` derive 是编译必需**（`params(ChatStreamQuery)` 展开为 `IntoParams::into_params`，utoipa 5.5.0 无 ToSchema 自动实现），实现时同步在 `router.rs` 引入 `use crate::shared::schema::chat::ChatStreamQuery;`。

5. **就绪事件不编 sequence**：sink 侧事件序号从 0 递增（`AtomicU64::new(0)`，RUN_STARTED 即 0）。就绪事件由 gateway 注入、不经 sink，若也带 `sequence: 0` 会造成排序键冲突；且就绪事件恒为订阅首事件（前端收到后才 POST，时序上先于一切 run 事件），按到达顺序消费无歧义。若未来需要统一排序键，可升级为「gateway 维护独立序号空间」——本期不做，记录备查。

6. **`source = "gateway"`**：RAW 事件的 `source` 字段标识产出方（artifact / title 均为 agent 侧），就绪事件由 gateway 注入，`source` 用 `"gateway"` 明确注入方，前端可按 `source` 路由渲染策略。
