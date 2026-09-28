---
trigger: always_on
---

# FacAI 编码规则

> 本规则始终生效。编写或修改任何 `.rs` 文件前，必须遵守以下全部指令。
> 架构背景详见 `ARCHITECTURE.md`；本文件是落地到代码层的可执行约束。

***

## 1. 依赖方向（红线）

判定口诀：`use crate::` 路径只能往下走，禁止反向。

**禁止的 import，出现即视为违规：**

- `shared/` 内不得出现 `use crate::agent` / `crate::gateway` / `crate::worker` / `crate::cli`。

- 叶子模块（`shared/config`、`shared/schema`、`shared/logger`、`shared/auth`、`shared/policy`，见 `ARCHITECTURE.md` §1）之间不得互相 import。

- `shared/models/` 不得 import `shared::db::*`；Entity 只描述结构，不含查询逻辑。

- `shared/db/` 不得 import `shared::models::*`；查询层用泛型 `E: EntityTrait`，不绑定具体 entity。

- `agent/` 不得 import `gateway` 或 `worker`；应用层模块之间只经接口/channel 协作。

**允许的依赖方向（仅此白名单）：**

```
main.rs → cli, shared::logger
cli → agent, gateway, worker, shared
agent → shared
gateway → shared, agent(仅接口)
worker → shared, agent(仅接口)
shared::db → shared::config, shared::schema
shared::models → shared::models::base（仅内部）
```

## 2. import 与模块可见性

- 跨模块一律绝对路径：`use crate::shared::config::loader::AppConfig;`，禁止 `use super::super::...` 的多级相对跳跃。

- 模块内部可用 `super::` 或 `crate::shared::models::base::*`。

- 新增子模块必须在对应 `mod.rs` 中 `pub mod xxx;` 登记，未登记的文件不得被引用。

- 内部实现细节不要 `pub`；`mod.rs` 决定对外可见面。

- 新增的 `use` 引入了 crate 外依赖时，确认 `Cargo.toml` 已声明。

## 3. 错误处理与日志

- 默认返回 `anyhow::Result<T>`；gateway handler 使用 `Result<Res, ApiError>`（见 `gateway/handler/error.rs`），通过 `From` 自动转换底层错误。

- 错误向上传播用 `?`，不要用 `.unwrap()` / `.expect()` 处理可能失败的操作（测试代码除外）。

- 日志用 `tracing` 宏（`info!` / `warn!` / `error!` / `debug!`），不要用 `println!`（CLI 占位输出除外）。

- 日志中涉及连接串、密钥等敏感信息时，不要打印完整明文。

## 4. Entity / 数据库约定

- 新建 sea-orm Entity 必须使用 `models/base.rs` 的宏：

  - 普通表用 `entity_base!("table_name", { ... })`。

  - 多租户表用 `entity_base_with_tenant!("table_name", { ... })`，自动包含 `tenant_id`。

- Entity 固定字段：`id: i64`（雪花 ID）、`created_at: i64`、`updated_at: i64`、`deleted_at: Option<i64>`（软删除）。

- ID 生成调用 `base::next_id()`，时间戳调用 `base::now_millis()`，不要自行 `chrono` 或随机数。

- 查询逻辑放 `shared/db/`（`reader` 查询、`operator` 增删改），调用方组合 entity + db 泛型方法。

- 单条用 `reader::one`，全量用 `reader::all`，分页用 `reader::list`（入参 `Pagination`，返回 `PaginatedResult`）。

## 5. 数据结构 / DTO

- API 请求响应体、枚举、分页结构等放 `shared/schema/`，与 `models/`（数据库 Entity）严格分离。

- `schema/` 内结构体 derive `Serialize` / `Deserialize`（按需），不含数据库逻辑。

- **雪花 ID 一律使用** **`SnowflakeId`** **新类型，禁止裸** **`i64`**：`shared/schema/` 下任何 id / `*_id` 字段（含 `Option<>`）必须声明为 `crate::shared::schema::SnowflakeId`（或 `Option<SnowflakeId>`），不得用 `i64` / `u64`。`SnowflakeId` 已实现序列化恒为 string、反序列化兼容 string/number（JS 无法精确表示 19 位整数，见 ADR-015），并实现 `From<i64>` / `From<SnowflakeId> for i64` 与 DB 层互转。仅时间戳/计数等非 ID 语义字段可继续用 `i64`。

- TOML 配置字段是 kebab-case（如 `max-concurrency`），Rust 字段是 snake\_case，用 `#[serde(rename = "...")]` 映射。

## 6. 配置

- 配置由入口处加载一次：`AppConfig::from_file(...)?` 后立即 `cfg.validate()`。

- `validate()` 对非法配置直接 `exit(1)`，业务代码只接收已校验的 `&AppConfig` 或其子结构。

- 业务模块不得自行读文件或重新解析配置。

- 新增配置字段时，同步更新 `config.toml`、`config.example.toml`、`loader.rs` 结构体与 `validate()` 校验逻辑，三处缺一不可。

## 7. 注释与命名

- 注释用中文，与现有代码风格保持一致。

- 公开函数必须有 `///` 文档注释，说明用途和关键参数。

- 模块级 `//!` 注释描述该文件/模块职责。

- 命名遵循 Rust 惯例：类型 PascalCase、函数变量 snake\_case、常量 UPPER\_SNAKE\_CASE。

## 8. 复用与代码组织

- **能复用的绝不重新造轮子**：优先复用项目已有代码和标准库，避免重复实现已存在的功能。

- **复杂功能先调研社区方案**：引入新依赖前，先确认 crates.io 是否已有成熟、维护活跃的 crate，实在没有才考虑自己实现。

- **决定自己造轮子必须有充足理由**：在 commit / PR 说明中给出明确依据（如「社区方案过重，引入成本高于自实现」「现有 crate 不满足 XXX 约束」），不得仅凭「不想引依赖」就自行实现。

- **严禁脚本堆叠式的屎山代码**：大段可复用的逻辑必须抽成函数或模块；同一段代码不得在多处复制粘贴，发现重复即应提取为公共函数。

- **函数与文件长度控制**：不建议超长 `fn` 和超长单文件；但若业务确有必要允许保留——同样反对为了拆分而拆分，导致大量碎片文件和碎片函数。

## 9. 提交前自检

改动涉及模块依赖时，运行自检脚本确认无越界（依赖方向由脚本 §1 覆盖，勿再手工 grep）：

```bash
bash .workbuddy/skills/facai-selfcheck/scripts/selfcheck.sh --fast
```

> 手工核对单条规则时的坑：`src/shared/schema/` 等叶子模块**内部**子模块互引是合法的（如 `agui.rs` 引 `schema::chat::ContentBlock`），只有**跨叶子模块**（`config` / `schema` / `logger` / `policy` 之间）的引用才算越界。用「扫整个 `src/shared/schema/` 目录找 `use crate::shared::schema::`」这类写法会把自引用误报为红线违规。

## 10. Agent 运行时边界（checkpoint / 挂起 / 拦截）

> 依据 `docs/plans/04-agent-runtime-evolution/` 演进重构方案（移植 Tirea/Awaken 边界思想，参考但不依赖）。
> 以下约束是 agent 运行时的架构红线，改动 `src/agent/` 时必须遵守。

### 10.1 持久化写入口唯一（红线）

- LoopEngine 对 DB 的一切写入 **MUST** 经 `ConversationContext::checkpoint()` 唯一入口（一轮 turn 一个事务），**禁止**在循环体内散落 `save_msg` / `update_status` / `save_tool_execution` 直调。

- `checkpoint()` 失败 **MUST** 整体回滚（消息 + 审计 + run 快照 + 会话状态同事务），**MUST NOT** 部分落盘。

- 旧方法（`save_msg` 等）仅保留给网关工具 / 测试使用，不得出现在运行时主路径。

- 新增表 Entity **MUST** 用 `entity_base_with_tenant!` 宏（见 §4）。

### 10.2 挂起与恢复语义（红线）

- 需要外部决策的工具（`ask_user`）**MUST** 返回 `ToolResult::suspend(...)` 进入挂起流程，**禁止**用"返回文本 + 直接结束"模拟。

- 挂起的工具调用 **MUST** 记录到 `Session.suspended_calls` 并持久化到 `agent_run_snapshots.state`，run 状态置为 `waiting`。

- 恢复决策 **MUST** 经 `agent_resume_decisions` 表提交，恢复流程 **MUST** 从持久化决策 + run 状态推导，**禁止**绕过决策表直接改写消息历史。

- 纯内存模式（`conversation_id = None`）**MAY** 将挂起降级为直接返回文本，但持久化模式 **MUST NOT** 降级。

### 10.3 Hook 决策优先级（红线）

- `PreToolUse` 多 hook 决策 **MUST** 按以下优先级合并：`Deny(Block)` > `Suspend` > `SetResult` > `Modify` > `Allow`。

- 同优先级冲突 **MUST** 取首个决策并 `warn!` 日志（视为配置错误）。

- `Suspend` 决策 **MUST** 进入挂起流程（10.2），`SetResult` 决策 **MUST NOT** 执行工具本体。

- Hook **MUST NOT** 直接修改 LoopEngine 状态，只能通过返回 `HookDecision` 间接影响（沿用 §原规则）。

### 10.4 推理相位注入

- LoopEngine 在 `provider.chat_stream` 前后 **MUST** 调用 `HookEngine` 的 `before_inference` / `after_inference` 注入点（新 Hook 方法带默认实现，向后兼容）。

- `BeforeInference` 只允许通过返回 `HookDecision` / 修改 `InferenceRequest` 间接影响请求，**MUST NOT** 直接持有或改写 Session 历史。

### 10.5 自检命令

```bash
# 运行时主路径不得散落写入口（应无输出，checkpoint 调用除外）
grep -rn -E "\.save_msg\(|\.update_status\(|\.save_tool_execution\(" src/agent/loop_engine.rs
```

## 11. 决策存档（红线）

> 决策存档机制见 `decisions/README.md`（ADR 编号模式）与 `.workbuddy/skills/facai-decision/SKILL.md`（建档流程）。
> 本约束适用于所有文档与代码改动前的决策阶段，改动项目前必须先确认决策已归档。

### 11.1 触发条件（MUST）

用户提出以下任一输入时，**MUST** 调用 `/facai-decision` 技能创建或更新 `decisions/` 下的 ADR 文档，并同步更新 `decisions/README.md` 总纲索引：

- 新的架构方向 / 设计决策（如模块边界调整、分层变更）

- 新机制引入（如新的引擎、新的上下文管理方式、新的运行时能力）

- 既有约束 / 红线的变更（如编码规则、依赖方向、数据契约）

- 契约级改动（新表、新接口、schema 变更、迁移策略调整）

- 取代或废弃既有决策（新 ADR 标注 `Supersedes`，旧 ADR 状态改 `Superseded`）

### 11.2 禁止项（MUST NOT）

- **MUST NOT** 跳过存档直接进入实现：未建档的决策不得进入 `/facai-plan` 计划或编码阶段。

- **MUST NOT** 只建/改 ADR 正文而不更新 `decisions/README.md` 索引。

- **MUST NOT** 静默改写已 Accepted 的决策：任何变更必须在「修订记录」追加条目，方向性推翻按「取代」处理。

- **MUST NOT** 在 ADR 中写实现细节（归 `docs/plans/`），或迁移 `docs/design/` 历史文档正文（保留原处，仅索引登记链接）。

### 11.3 文档分工

| 目录               | 记录内容                             |
| ---------------- | -------------------------------- |
| `decisions/`     | 为什么这么做（决策、理由、后果，ADR 编号）          |
| `docs/design/`   | 历史方案设计正文（只减不增，新决策一律进 decisions/） |
| `docs/plans/`    | 怎么实现（分步骤实现计划）                    |
| `docs/research/` | 外部方案调研                           |

### 11.4 自检命令

```bash
# decisions/ 下所有 ADR 均应在索引中登记（应无输出）
ls decisions/*.md | grep -v TEMPLATE | grep -v README | while read f; do grep -q "$(basename $f)" decisions/README.md || echo "未登记索引: $f"; done
```

## 12. 行为契约同步（红线）

> 行为契约见 `spec/`（agent / database / api / auth / migration），更新方法论见 `.workbuddy/skills/facai-contract/SKILL.md`，决策依据见 `decisions/003-behavior-contract-governance.md`。

### 12.1 检查义务（MUST）

每次代码变更或决策变更完成后，**MUST** 检查是否涉及行为契约更新——「检查」是强制动作，「是否更新」按 §12.2 判定（不强制必须更新）。

触发检查的场景：

- 代码变更涉及 `shared/models/`、`shared/db/`、`shared/schema/`、`gateway/handler/`、`gateway/router.rs`、`gateway/error.rs`、`gateway/middleware/`、`shared/auth/`、`src/agent/`、`src/migration/` 任一目录

- 决策变更（`decisions/` ADR 建档 / 修订）涉及上述源码域的行为时

### 12.2 更新判定

- 检查结果 = 无行为变化 → 不需要更新，检查通过即可

- 检查结果 = 有行为变化且有明确依据（最新 ADR 决策、用户明确指示）→ **直接更新**对应 spec

- 检查结果 = 不确定（临时想法但违背既有契约 / 信息不足）→ **MUST** 询问用户，按用户要求更新

- 更新动作经 `/facai-contract` 技能执行（含冲突检查与验证闭环）

### 12.3 自动修补

- 运行 `facai-selfcheck` 时，确定性缺失（新增表名 / 迁移名未登记到 spec 清单）由脚本自动修补进对应 spec（幂等追加，修补行显式标注）

- 非确定性缺失（行为描述变化，需语义判断）保持 WARN，提示调用 `/facai-contract` 处理

### 12.4 自检命令

```bash
# §行为契约同步 由 selfcheck.sh 自动检测（含自动修补），无需手工命令
bash .workbuddy/skills/facai-selfcheck/scripts/selfcheck.sh --fast
```

## 13. AG-UI 协议合规（红线）

> 决策依据：[ADR-012](../../decisions/012-ag-ui-protocol-compliance.md)；协议说明书：[docs/research/ag-ui-协议说明书.md](../../docs/research/ag-ui-协议说明书.md)。
> 项目使用 AG-UI 协议构建智能体流式输出体系，所有事件扩展与 chat 相关接口改造 **MUST** 严格遵循 AG-UI 标准协议规范。

### 13.1 强制约束（MUST）

- 流式事件 `type` 字段 **MUST** 使用官方 `SCREAMING_SNAKE_CASE` 事件名（如 `TEXT_MESSAGE_CONTENT`、`RUN_STARTED`、`TOOL_CALL_END`），**禁止自创事件名**。

- 事件字段 **MUST** 遵循官方 schema：字段名 camelCase、含义与可选/必选对齐官方定义。

- 事件适用场景 **MUST** 遵循官方语义：

  - 三段式流（`*_START` → `*_CONTENT`/`*_ARGS` → `*_END`）用于文本消息、工具调用、推理消息；

  - 快照-增量（`*_SNAPSHOT` / `*_DELTA`）用于状态与活动同步；

  - `RUN_STARTED` / `RUN_FINISHED` / `RUN_ERROR` 是必发边界事件。

- 新增能力 **MUST** 优先映射到官方已有事件类型（含 Draft 事件）；仅当官方协议确实无对应类型时，方可使用 `CUSTOM` 事件扩展，并在 commit / ADR 中说明依据。

- 所有 wire 事件类型定义 **MUST** 集中在 `shared/schema/agui.rs`，翻译逻辑在 `agent/provider/stream_sink.rs`。

### 13.2 禁止项（MUST NOT）

- **MUST NOT** 自创事件 type 名（如 `TEXT_DELTA`、`STREAM_CHUNK` 等非官方值）。

- **MUST NOT** 篡改标准字段的语义（如把 `messageId` 用于非消息标识用途）。

- **MUST NOT** 使用已废弃事件（`THINKING_*` 系列，1.0.0 将移除），**MUST** 使用 `REASONING_*` 替代。

- **MUST NOT** 在 `shared/schema/agui.rs` 之外的地方定义新的 wire 事件 type。

### 13.3 扩展字段规则

- AG-UI schema 带 `passthrough`，允许自定义扩展字段（如 `sequence`、`sessionId`、`turn`、`stopReason`）。

- 扩展字段 **MUST** 以 camelCase 命名，**MUST NOT** 与标准字段重名。

- 扩展字段是可选的补充信息，消费端可忽略；标准字段不得被省略或语义覆盖。

### 13.4 自检命令

```bash
# 检查 agui.rs 中事件 type 是否均为官方 SCREAMING_SNAKE_CASE（人工核对协议说明书）
grep -n 'SCREAMING_SNAKE_CASE' src/shared/schema/agui.rs
# 检查是否存在已废弃的 THINKING_* 事件（应无输出）
grep -rni 'thinking_' src/shared/schema/agui.rs src/agent/provider/stream_sink.rs
```

