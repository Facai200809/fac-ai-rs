# 步骤 1：shared 基础类型扩展（Artifact 块 + artifact_paths DTO/entity + 路径工具下沉）

> 文件：`Cargo.toml`（sea-orm feature）、`src/shared/schema/chat.rs`、`src/shared/schema/artifact.rs`、`src/shared/models/chat.rs`、`src/agent/context/compactor.rs`、`src/agent/provider/core.rs`、`src/agent/store.rs`、`src/agent/tool/trait.rs`、`src/agent/tool/builtin/data.rs`、`src/cli/repl.rs`
> 依赖：无（本步骤是全部后续步骤的类型基础）
> 决策依据：ADR-028 决策 2（artifact_paths 列）、决策 5（artifact 消息）、决策 6（Artifact 块不进 LLM 上下文）、Q3（相对路径形态）；用户已确认**方案 A**（路径工具下沉 shared 共用）

---

## 目标

在 shared 层建立产物域基础类型与共用工具：① `ContentBlock` 新增 `Artifact` 变体（消息流展示用）+ `Message::assistant_artifact` 构造器；② `Conversation` DTO 与 conversation entity 同步新增 `artifact_paths` 字段（`Vec<String>`，需 sea-orm `postgres-array` feature 一并开启）；③ 产物路径工具自 `agent/tool/builtin/data.rs` **下沉**到 `shared/schema/artifact.rs`（用户已确认方案 A，write_file/read_file/ls_dir 与 gateway media 路由共用一套），data.rs 改为 import 复用；④ 所有 `ContentBlock` 的 exhaustive match 补齐 Artifact 分支——推理上下文构建处**过滤**（ADR-028 决策 6，块级过滤 + `convert_history_to_genai` 消息级跳过空 parts，见设计要点 2），展示处**保留**。

---

## 模块结构

```
Cargo.toml                       ← sea-orm 新增 "postgres-array" feature（Vec<String> → text[]）
src/shared/schema/
├── chat.rs                      ← ContentBlock::Artifact 变体 + Message::assistant_artifact + Conversation.artifact_paths
├── artifact.rs                  ← 产物域模块：既有 ArtifactRule（DSL 数据契约，保留不标废弃）
│                                   + 新增常量（WRITE_FILE_TOOL / ARTIFACT_EVENT_TYPE / ALLOWED_ARTIFACT_EXTENSIONS）
│                                   + 路径工具下沉（resolve_workspace_path / is_safe_relative_path /
│                                     is_allowed_artifact_extension / workspace_relative_path）
└── mod.rs                       ← 已有 pub mod artifact;（不变，本步骤只扩展文件内容）
src/shared/models/
└── chat.rs                      ← conversation entity 增 artifact_paths: Vec<String>（字段 + feature 同步骤落地）
src/agent/
├── context/compactor.rs         ← estimate_content_block_tokens / serialize_history_for_summary 适配 Artifact（跳过）
├── provider/core.rs             ← convert_blocks_to_parts 块级过滤 + convert_history_to_genai 消息级跳过空 parts（不进 LLM 上下文）
├── store.rs                     ← model_to_message 过滤 Artifact 块（load_recent_messages 恢复路径）
├── tool/trait.rs                ← Tool trait 新增 produces_artifact() 标记（默认 false）
├── tool/builtin/data.rs         ← 移除本地私有路径工具实现，改 import shared（方案 A）
└── cli/repl.rs                  ← format_message 展示 Artifact 块（保留展示）
```

---

## 核心定义

### 1. `ContentBlock` 新增变体（shared/schema/chat.rs）

```rust
/// 产物文件块——write_file 完整成功后登记（ADR-028 决策 5）
///
/// 仅用于前端展示与历史回放；构建推理上下文时**必须过滤**（ADR-028 决策 6），
/// 不注入 LLM（provider 序列化未知块类型可能报错）。
/// 序列化 tag = `artifact`：`{ "type": "artifact", "path": "data.json" }`
Artifact {
    /// workspace 相对路径（前端拼 media URL 用，ADR-028 Q3）
    path: String,
},
```

### 2. `Message` 构造器（shared/schema/chat.rs）

```rust
/// 助手产物消息——role = assistant，content = [Artifact { path }]
pub fn assistant_artifact(path: impl Into<String>) -> Self { ... }
```

### 3. `Conversation` DTO（shared/schema/chat.rs）

```rust
pub struct Conversation {
    // ... 既有字段不变
    /// 会话级产物路径索引（text[]，write_file 成功追加；默认空数组，ADR-028 决策 2）
    pub artifact_paths: Vec<String>,
    pub created_at: i64,
    pub updated_at: i64,
}
model_dto!(Conversation, crate::shared::models::chat::conversation::Model, {
    id, tenant_id, user_id, title, model, system_prompt, status, max_turns, max_cost_usd,
    total_turns, total_cost_usd, artifact_paths, created_at, updated_at
});
```

### 4. conversation entity 字段（shared/models/chat.rs）

```rust
pub mod conversation {
    entity_base_with_tenant!("chat_conversations", {
        user_id: i64,
        title: String,
        model: String,
        system_prompt: Option<String>,
        status: String,
        max_turns: i32,
        max_cost_usd: f64,
        total_turns: i32,
        total_cost_usd: f64,
        /// 会话级产物路径索引（text[]，默认空数组；write_file 成功追加，ADR-028 决策 2）
        artifact_paths: Vec<String>,
    });
    // Relation 不变
}
```

### 5. Cargo.toml（sea-orm feature 扩展）

```toml
sea-orm = { version = "2.0.0", features = [
    "sqlx-postgres",
    "runtime-tokio-rustls",
    "macros",
    "with-json",
    "postgres-array",   # 新增：启用 Vec<String> → text[] 映射（ADR-028 决策 2，与 entity 字段同步骤落地）
] }
```

### 6. 产物域常量与路径工具（shared/schema/artifact.rs，方案 A 已确认）

```rust
//! 产物域：DSL 规则 DTO（ArtifactRule，ADR-013 数据契约，保留）+ 产物常量 + 路径工具。
//!
//! 路径工具自 `agent/tool/builtin/data.rs` 下沉（方案 A，用户已确认）——
//! write_file/read_file/ls_dir 与 gateway media 路由（步骤 5）共用同一套
//! 越界校验与类型白名单，避免两处规则漂移。

/// write_file 工具名（loop_engine 三动作检测 + media 路由共用）
pub const WRITE_FILE_TOOL: &str = "write_file";
/// 单发产物事件的 event_type（ADR-028 决策 3，前端按 source + event_type 路由）
pub const ARTIFACT_EVENT_TYPE: &str = "artifact-file-written";
/// 产物类型白名单（write_file 写入白名单与 media 读取白名单是同一份集合；
/// 原名 data.rs 私有 `ALLOWED_WRITE_EXTENSIONS`，下沉时统一命名）
pub const ALLOWED_ARTIFACT_EXTENSIONS: &[&str] = &["md", "json", "html", "ts", "tsx", "svg"];

/// 解析工具/媒体路径——相对路径校验后拼 workspace 前缀；workspace 内绝对路径直接使用；越界返回 None
///（自 agent/tool/builtin/data.rs 原样下沉，write_file/read_file/ls_dir 与 media 路由共用）
pub fn resolve_workspace_path(workspace: &Path, path: &str) -> Option<PathBuf> { ... }

/// 检查相对路径是否安全（不允许 `..` 越过 workspace 根；纯词法检查）
pub fn is_safe_relative_path(rel: &str) -> bool { ... }

/// 扩展名是否在 ALLOWED_ARTIFACT_EXTENSIONS 白名单内（write_file 写入校验 + media 读取校验共用）
pub fn is_allowed_artifact_extension(path: &str) -> bool { ... }

/// 由工具调用参数推导 workspace 相对路径（新增，ADR-028 Q3 相对路径形态）：
/// - 相对路径 → 原样（与工具参数一致，如 `data.json`）
/// - workspace 内绝对路径 → strip_prefix(workspace)
/// - 其他（越界等）→ None（不登记产物）
pub fn workspace_relative_path(workspace: &Path, path: &str) -> Option<String> { ... }
```

### 7. data.rs 改造（agent/tool/builtin/data.rs，方案 A）

```rust
// 移除本地私有实现：resolve_workspace_path / is_safe_relative_path / ALLOWED_WRITE_EXTENSIONS / is_allowed_write_extension
// 改为 import shared 同一套（write_file/read_file/ls_dir 三个调用点行为不变）：
use crate::shared::schema::artifact::{
    resolve_workspace_path,
    is_allowed_artifact_extension,
};
// 原 is_allowed_write_extension(...) 调用点替换为 is_allowed_artifact_extension(...)
```

### 8. `Tool` trait 产物标记（agent/tool/trait.rs）

```rust
/// 是否为产物产出工具——完整成功后 LoopEngine 触发三动作（ADR-028 决策 5）
///
/// 默认 false（向后兼容）；`WriteFileTool` 重写为 true。
/// 用 trait 标记而非 loop_engine 硬编码工具名，未来产物工具可扩展（如 run_script 落盘文件）。
fn produces_artifact(&self) -> bool { false }
```

### 9. exhaustive match 适配（全部跳过/过滤 Artifact）

| 文件/函数 | 处理 | 理由 |
|-----------|------|------|
| `agent/context/compactor.rs` `estimate_content_block_tokens` | `ContentBlock::Artifact { path } => estimate_tokens(path)` | exhaustive match 编译要求；路径极短，按文本估算即可 |
| `agent/context/compactor.rs` `serialize_history_for_summary` | `ContentBlock::Artifact { .. } => continue`（同 Reasoning） | 产物路径不进摘要输入 |
| `agent/provider/core.rs` `convert_blocks_to_parts` | 块级过滤：`filter(|b| !matches!(b, ContentBlock::Artifact { .. }))` | ADR-028 决策 6：run 内新写入的 artifact 消息在 session.history 中，推理前必须剔除，否则 genai 序列化未知块类型报错 |
| `agent/provider/core.rs` `convert_history_to_genai` | **消息级跳过（新增）**：非 System 角色消息转换出的 parts 为空时 `continue` 整条跳过 | 纯 Artifact 消息（content 仅 `[Artifact{path}]`）经块级过滤后 parts = `[]`，若仍构造 `ChatMessage::assistant(MessageContent::from_parts(vec![]))`，genai `MessageContent` 是 `#[serde(transparent)] Vec<ContentPart>`，空 parts 序列化为 `content: []`——多数 provider 拒绝空 content 的 assistant 消息，正是 ADR-028 决策 6 要避免的「provider 序列化报错」变体；两级联：块级过滤保证不泄漏 Artifact 块，消息级跳过保证不产生空 content 请求 |
| `agent/store.rs` `model_to_message` | 过滤 Artifact 块（`from_value` 后 filter） | ADR-028 决策 6：`load_recent_messages` 恢复路径同步过滤，DB 恢复的历史不含 Artifact 块 |
| `cli/repl.rs` `format_message` | `ContentBlock::Artifact { path } => format!("[artifact] {path}")` | REPL history 命令可见性，保留展示 |

---

## 调用关系

```
shared/schema/chat.rs ContentBlock::Artifact
   │
   ├─→ store.rs model_to_message ──→ load_recent_messages ──→ session.history（已过滤）
   ├─→ provider/core.rs convert_blocks_to_parts ──→ genai ChatRequest（已过滤）
   ├─→ compactor.rs estimate/serialize（跳过）
   └─→ cli/repl.rs format_message（展示）

shared/schema/artifact.rs 路径工具（方案 A 已确认）
   ├─→ agent/tool/builtin/data.rs（write_file/read_file/ls_dir 复用，本地实现删除）
   └─→ gateway media handler（步骤 5 复用，越界校验同一套）
```

---

## 设计要点

1. **Artifact 块放 shared/schema/chat.rs 而非 agent 层另建**：`ContentBlock` 是 agent 与 gateway 共用的消息领域类型（历史教训：master loop 曾在 agent 另建 Message 造成双套脱节）。artifact 消息要同时被 messages 表 JSONB 存储、gateway `MessageRecord` 回放、前端展示消费——只有扩展现有 shared 类型才能三处同源（复用优先决策树第 2/4 分支：shared 已有实现，直接扩展，无需新建）。

2. **决策 6 的过滤放两处（store 恢复路径 + provider 序列化路径）**：`load_recent_messages`（`model_to_message`）过滤保证跨 run 恢复的历史不含 Artifact 块；`convert_blocks_to_parts` 过滤保证**同一 run 内**新写入的 artifact 消息（已 `session.append`）在下一轮推理时不泄漏给 provider。两处缺一不可：只过滤前者，run 内第二轮推理就会带 Artifact 块；只过滤后者，恢复路径的 token 估算会虚高。
   **⚠️ 必须配套消息级跳过（review 修订）**：`convert_history_to_genai`（provider/core.rs L396~L429）对每条非 System 消息无条件构造 `ChatMessage`，不做空 parts 防护。`assistant_artifact` 消息的 content 只有 `[Artifact{path}]` 一个块，块级过滤后 parts = `[]`，genai `MessageContent`（`#[serde(transparent)] Vec<ContentPart>`）会序列化为 `content: []`——多数 provider（OpenAI/DeepSeek 兼容）拒绝空 content 的 assistant 消息，直接违背决策 6「不因序列化报错」的意图。故 `convert_history_to_genai` 必须对转换后 parts 为空的非 System 消息 `continue` 整条跳过（消息级过滤），与块级过滤两级联；User/Tool 角色消息理论上不会为空（必有文本），该跳过是纯防御。

3. **展示处保留 Artifact 块**：`cli/repl.rs format_message` 与 gateway `MessageRecord` 不做过滤——artifact 消息的用途就是「前端展示 + 历史回放」（ADR-028 决策 6 原文），只有推理上下文两个入口过滤。

4. **`produces_artifact()` 用 trait 标记而非工具名字符串比较**：loop_engine 不硬编码 `"write_file"`，产物工具身份由工具自身声明（默认 false 零影响）；未来 `run_script` 等落盘工具要产出产物时只需重写该方法，三动作逻辑零改动。路径仍从 `args["path"]` 提取（write_file 的参数契约），相对路径推导收敛到 shared 的 `workspace_relative_path`。

5. **路径工具下沉（方案 A，用户已确认）——复用/改造/选型记录**：`resolve_workspace_path` / `is_safe_relative_path` / `ALLOWED_WRITE_EXTENSIONS` / `is_allowed_write_extension` 原为 `agent/tool/builtin/data.rs` 私有实现，gateway media 路由（步骤 5）需要同款越界校验，但 `gateway` 引用 `agent` 违反依赖方向红线（ARCHITECTURE.md §3.2）。按复用优先决策树第 3 分支向用户确认，**用户选择方案 A：下沉 `shared/schema/artifact.rs` 两边共用（推荐项）**。选型理由：① 白名单与越界判定是「产物域」的领域规则而非工具实现细节，下沉到 shared/schema 后 agent 与 gateway 各自只保留调用；② 避免两套规则漂移——media 暴露了 write_file 写不出的类型等于白开一个口子；③ 与 ADR-028 Q1「复用工具层路径校验思路」的措辞一致，零重复实现。白名单常量下沉时统一命名为 `ALLOWED_ARTIFACT_EXTENSIONS`（写入/读取同一份集合，中性命名），`is_allowed_write_extension` 更名为 `is_allowed_artifact_extension`（write 语境不适用于 media 读取侧）。

6. **`postgres-array` feature 与 entity 字段同步骤落地**：sea-orm 2.0 默认不启用数组支持，entity 写 `Vec<String>` 需开 `postgres-array`（透传 sea-query/sqlx 的 array 类型注册），且 `model_dto!` 宏逐字段映射要求 DTO 与 entity 两侧字段集同时一致——三者（feature + entity 字段 + DTO 字段）必须在同一步骤落地才能编译通过，故本步骤一并完成；PG 列由步骤 2 迁移落地（本步骤只保证类型层一致，运行时查询依赖迁移已执行）。

7. **`workspace_relative_path` 是唯一新增的路径函数**：其余下沉函数均为原样搬迁（行为零变化，write_file/read_file/ls_dir 调用点仅改 import）。新增函数解决 Q3 相对路径形态的归一问题——工具参数可能是绝对路径（workspace 内），需统一推导为相对路径后再登记，保证事件 / 消息 / artifact_paths 三处存的形态一致。
