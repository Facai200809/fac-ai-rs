# 计划 20：产物文件传输（一期极简：media 路由 + artifact_paths + 单发事件）

> **决策依据**：[ADR-028](../../../decisions/028-artifact-file-transmission.md)（Q1-Q4 已定稿，本批决策）、[ADR-013](../../../decisions/013-artifact-sink.md)（被废弃的旧机制，代码保留）、[ADR-007](../../../decisions/007-ag-ui-wire-format.md) / [ADR-012](../../../decisions/012-ag-ui-protocol-compliance.md)（Custom→RAW 通道合规依据）
>
> **目标**：为 `write_file` 写入 workspace 的产物文件建立对外传输通道——gateway 静态 media 路由（`GET /media/{conversation_id}/{*path}`）直读 workspace 文件（ADR-028 决策 1/Q1）；`write_file` 完整成功后执行三动作（单发 RAW 产物事件 + assistant artifact 消息 + conversations.artifact_paths 追加，DB 侧随 StepEnd checkpoint 同事务原子落库，ADR-028 决策 3/5/Q4）；旧 ArtifactSink 三段式产物事件与旁路停用装配、标记废弃（ADR-028 决策 4）。验证命令：`cargo build` + `cargo test --lib`（新增/更新单测全绿）+ `bash .agents/skills/facai-selfcheck/scripts/selfcheck.sh --fast`。

---

## 架构总览

改动横跨 shared（类型 + 路径工具下沉）/ migration（表结构）/ agent（checkpoint + 事件）/ gateway（media 路由），全链路：

```
src/
├── shared/
│   ├── schema/
│   │   ├── chat.rs            ← ContentBlock 新增 Artifact 变体 + Message::assistant_artifact
│   │   │                        + Conversation DTO 新增 artifact_paths: Vec<String>
│   │   └── artifact.rs        ← 产物域模块：既有 ArtifactRule（DSL 数据契约，保留）
│   │                            + 新增产物常量（WRITE_FILE_TOOL / ARTIFACT_EVENT_TYPE）
│   │                            + 路径工具自 data.rs 下沉（方案 A 已确认）：
│   │                              resolve_workspace_path / is_safe_relative_path /
│   │                              ALLOWED_ARTIFACT_EXTENSIONS / is_allowed_artifact_extension /
│   │                              workspace_relative_path
│   └── models/chat.rs         ← conversation entity 新增 artifact_paths: Vec<String>（text[]）
├── migration/
│   └── m20260816_000001_artifact_paths.rs   ← ALTER chat_conversations ADD artifact_paths text[]
├── agent/
│   ├── loop_engine.rs         ← 核心：FEEDBACK 循环 write_file 成功检测 → 三动作
│   │                            （emit 单发事件 + artifact 消息 + delta_artifacts 收集）
│   ├── store.rs               ← CheckpointDelta.artifact_paths + checkpoint() 同事务追加
│   ├── tool/trait.rs          ← Tool trait 新增 produces_artifact() 标记（默认 false）
│   ├── tool/builtin/data.rs   ← 路径工具移除本地私有实现，改 import shared（方案 A）
│   ├── mod.rs / repl.rs       ← ArtifactSink 旁路装配移除（直连 RedisStreamSink）
│   └── provider/
│       ├── core.rs            ← convert_blocks_to_parts 块级过滤 + convert_history_to_genai 消息级跳过（Artifact 不进 LLM 上下文）
│       ├── artifact_sink.rs   ← [DEPRECATED] 标记（代码保留）
│       ├── artifact_processor.rs / json_extractor.rs / artifact_rule.rs ← [DEPRECATED] 标记
│       └── stream_sink.rs     ← 零改动（Custom→RAW 翻译已存在，直接复用）
├── context/compactor.rs       ← Artifact 块跳过 token 估算与摘要序列化（exhaustive match 适配）
├── gateway/
│   ├── mod.rs                 ← AppState 新增 workspace_root
│   ├── router.rs              ← 注册 GET /media/{conversation_id}/{*path} + OpenAPI 存根
│   └── handler/business/media.rs  ← 产物文件下载 handler（JWT + 会话归属 + 越界 + 白名单）
├── cli/repl.rs                ← format_message 适配 Artifact 块展示
└── test/unit/                 ← loop_engine 三动作 / checkpoint 追加 / media 路径解析 / agui 翻译 等
```

**未涉及**（显式排除）：
- `src/agent/provider/stream_sink.rs` 与 `src/shared/schema/agui.rs`：**零改动**——`AgentStreamEvent::Custom` 与 `Custom → RAW` 翻译已存在（ADR-013 时期实现），新事件直接复用该通道，仅新增固定 `event_type = "artifact-file-written"` 约定（ADR-028 决策 3、`coding-rule.md` §13：非新 wire 类型）
- `src/worker/*`：worker 经 `AgentSession::new_persistent` 复用 repl.rs 装配逻辑，随步骤 6 一并停用旁路，无独立改动
- `agent_artifact_rules` 表与 gateway 侧规则数据：保留不动（ADR-013「代码与数据保留不删」）
- 对象存储 / 存储抽象接口：二期按需（ADR-028 备选 B/C 放弃）

---

## 决策映射表（ADR-028 全覆盖）

| ADR-028 条目 | 计划落点 |
|--------------|---------|
| 决策 1（media 路由直读 workspace，Q1） | [步骤 5](./05-media-route.md)：`GET /media/{conversation_id}/{*path}` + JWT/归属/越界/白名单 |
| 决策 2（conversations.artifact_paths text[]，Q3 相对路径） | [步骤 1](./01-shared-types.md)（DTO/entity 字段 + 常量）+ [步骤 2](./02-migration-entity.md)（迁移）+ [步骤 3](./03-checkpoint-artifact-paths.md)（追加写入） |
| 决策 3（Custom→RAW 单发事件，Q2） | [步骤 4](./04-write-file-three-actions.md)：`event_type = "artifact-file-written"`，payload 仅 path |
| 决策 4（旧三段式事件 + 旁路废弃，扣性能） | [步骤 6](./06-deprecate-artifact-sink.md)：停用装配、`#[deprecated]` + 文档双标记 |
| 决策 5（write_file 成功三动作，Q4 随 StepEnd 同事务） | [步骤 4](./04-write-file-three-actions.md)（事件+消息+收集）+ [步骤 3](./03-checkpoint-artifact-paths.md)（同事务落库） |
| 决策 6（artifact 消息不进 LLM 上下文） | [步骤 1](./01-shared-types.md)：`convert_blocks_to_parts` 块级过滤 + `convert_history_to_genai` 消息级跳过空 parts + `model_to_message` 过滤（review 修订：避免空 content assistant 消息） |
| 用户决策（方案 A：路径工具下沉 shared 共用） | [步骤 1](./01-shared-types.md)（下沉）+ [步骤 5](./05-media-route.md)（gateway 复用） |

---

## 步骤索引

| 步骤 | 文件 | 内容摘要 | 依赖 |
|------|------|---------|------|
| 1 | [01-shared-types.md](./01-shared-types.md) | shared 基础类型：`ContentBlock::Artifact` + `Message::assistant_artifact` + `Conversation.artifact_paths` DTO + conversation entity 字段 + sea-orm `postgres-array` feature + 产物路径工具自 data.rs 下沉（**方案 A 已确认**）+ 全部 exhaustive match 适配（compactor/provider/store/cli） | 无 |
| 2 | [02-migration-entity.md](./02-migration-entity.md) | `chat_conversations.artifact_paths text[]` 迁移 + `Migrator::migrations` 注册 | 1 |
| 3 | [03-checkpoint-artifact-paths.md](./03-checkpoint-artifact-paths.md) | `CheckpointDelta.artifact_paths` + `checkpoint()` 事务内追加（SELECT→合并→Set）+ `persist_step` 签名扩展 | 2 |
| 4 | [04-write-file-three-actions.md](./04-write-file-three-actions.md) | `write_file` 完整成功后三动作：单发 `artifact-file-written` 事件 + artifact 消息 + paths 收集（主路径 + replay 路径） | 1, 3 |
| 5 | [05-media-route.md](./05-media-route.md) | gateway media 路由：`GET /media/{conversation_id}/{*path}`（JWT + 会话归属 + 路径越界 + 类型白名单 + MIME），复用 shared 路径工具 | 1 |
| 6 | [06-deprecate-artifact-sink.md](./06-deprecate-artifact-sink.md) | ArtifactSink 旁路停用装配（mod.rs / repl.rs）+ 旧机制代码废弃标记 | 无 |
| 7 | [07-tests.md](./07-tests.md) | 单元测试：三动作断言 / checkpoint 追加 / 路径解析 / Custom→RAW 翻译 / Artifact 序列化 | 3, 4, 5, 6 |
| 8 | [08-contract-sync-verify.md](./08-contract-sync-verify.md) | spec 五件套同步（经 /facai-contract）+ 编译/测试/selfcheck 验证 + 提交 | 全部 |

---

## 依赖关系图

```
步骤 1（shared 类型 + 路径工具下沉 + entity 字段）──────────┐
   ├──→ 步骤 2（迁移）──→ 步骤 3（checkpoint）──→ 步骤 4（write_file 三动作）──┐
   │                                                      │                   │
   └──→ 步骤 5（media 路由，复用步骤 1 路径工具）──────────┼──→ 步骤 7（测试）──→ 步骤 8（契约 + 验证 + 提交）
                                                          │                   │
步骤 6（ArtifactSink 停用，无依赖）──────────────────────┘                   │
                                                                             ▲
```

- 步骤 1 → 2 → 3 → 4 串行（类型 → 表结构 → 写入口 → 业务动作，逐层叠加）
- 步骤 5 依赖步骤 1 的路径工具（方案 A 已确认，gateway → shared 复用）；**步骤 6 无依赖、可与 3/4/5 并行**（只改装配点与文档标记）
- 步骤 7 汇聚 3/4/5/6 后统一补测试；步骤 8 汇合全部后契约同步 + 验证提交

---

## 用户决策记录（复用优先决策树）

- **问题**：media 路由需要 `resolve_workspace_path` / `is_safe_relative_path` / 产物类型白名单的越界校验，但它们是 `src/agent/tool/builtin/data.rs` 的私有函数；gateway 直接引用会违反依赖方向红线（gateway → shared 白名单，ARCHITECTURE.md §3.2）。
- **用户决策**：**方案 A**——路径校验工具下沉到 `shared/schema/artifact.rs`，agent 工具（write_file/read_file/ls_dir）与 gateway media 路由**共用一套**（推荐项）。
- **落实**：见 [步骤 1](./01-shared-types.md)（下沉 + data.rs 改造）与 [步骤 5](./05-media-route.md)（gateway 复用）；复用/改造/选型理由记录在两步骤的「设计要点」。

---

## 约定

- **依赖方向**：全部改动落在 `agent → shared`、`gateway → shared` 白名单内；media 路由**禁止** import agent 层——路径工具经 shared 中转（`use crate::shared::schema::artifact::{resolve_workspace_path, is_allowed_artifact_extension, ...}`，方案 A 已确认）
- **唯一写入口（红线）**：artifact 消息 + artifact_paths 落库**必须**经 `ConversationContext::checkpoint()`（随 StepEnd），禁止在循环体直调 `save_msg` / `update_status`（`coding-rule.md` §10.1）
- **import 风格**：跨模块绝对路径 `use crate::shared::...`；`src/agent/` 新增 `use crate::shared::schema::artifact::*`
- **命名**：wire 事件 `event_type = "artifact-file-written"`、`source = "artifact"`（固定常量）；辅助方法 `register_written_artifact` / `workspace_relative_path` / `is_allowed_artifact_extension`（snake_case）
- **注释语言**：中文，公开项带 `///` 文档注释；废弃代码统一「模块级 `//! [DEPRECATED（ADR-028）]` + 公开项 `#[deprecated]` 属性」双标记
- **事件与 DB 同源**：单发事件 payload 的 `path` 与 artifact 消息 / artifact_paths 存的是同一份 workspace 相对路径（ADR-028 Q3：不存 URL、前端拼 media URL）
- **协议合规（红线）**：不新增 AG-UI wire 事件类型——复用 `Custom → RAW` 通道（`coding-rule.md` §13 + ADR-007/012），新事件只是约定固定 `event_type`
- **复用优先**：`Custom` 事件通道、`resolve_workspace_path` 校验、`OutputTruncator` 截断器、`persist_step` 薄封装全部复用，不另起炉灶；路径工具下沉为**已确认决策**（方案 A），不再有未决复用点

---

## Review 修订记录（facai-review，2026-08-16）

| 位置 | 修订内容 |
|------|---------|
| 步骤 1 | **消息级跳过（新增）**：`convert_history_to_genai` 对块级过滤后 parts 为空的非 System 消息整条 `continue`——纯 Artifact 消息会序列化为 `content: []` 的 assistant 消息，多数 provider 拒绝，违背 ADR-028 决策 6 意图（原计划仅块级过滤） |
| 步骤 3 | 直接构造 `CheckpointDelta` 的调用点由「run_core 一处」修正为「`run()`（L308）与 `resume_loop()`（L457）两处」，均需补 `artifact_paths: Vec::new()` |
| 步骤 4 | **挂起批次边界（待用户确认 Q2）**：write_file 成功 + 同批其他工具挂起时 FEEDBACK 整体跳过、三动作不触发且恢复不重放 write_file——产物永久漏登记；A 补登记 / B 接受边界，已提问 |
| 步骤 5 | **管理员豁免（待用户确认 Q1）**：原计划「管理员豁免对齐 chat_run 语义」与事实不符（chat.rs L48-50 无豁免、ADR-028 原文「同其它业务端点」）；豁免与否已提问 |
| 步骤 7 | 新增用例 `纯artifact消息不产生空content请求`（消息级跳过断言） |

---

## 用户决策补充确认（审核大厅答复，2026-08-16 02:49~02:50 +0800）

> review-plan 阶段就计划中两处「待确认」向用户提问，用户在审核大厅作答；答复已在此登记，coding 阶段必须按此落实。

- **Q1（步骤 5，media 路由会话归属校验）**：保留管理员豁免（SuperAdmin/TenantAdmin 可跨用户读取本租户产物）——便于管理侧预览任意会话产物；超出 chat_run 语义的差异需在 `spec/auth-contract` 显式登记。
- **Q2（步骤 4，write_file 成功 + 同批其他工具挂起）**：挂起分支 return 前补登记——对已成功完成的非挂起产物结果先行三动作（事件即时发，artifact 消息 / artifact_paths 随 waiting checkpoint 落库；该轮 tool_result 消息按既有 HITL 语义不注入）。
