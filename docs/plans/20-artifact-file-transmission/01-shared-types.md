# 步骤 1：shared 基础类型扩展（Artifact 块 + artifact_paths DTO + 产物路径工具）

> 文件：`src/shared/schema/chat.rs`、`src/shared/schema/artifact.rs`、`src/shared/models/chat.rs`（entity 字段，配合步骤 2）、`src/agent/context/compactor.rs`、`src/agent/provider/core.rs`、`src/agent/store.rs`、`src/cli/repl.rs`、`src/agent/tool/builtin/data.rs`（路径工具下沉）
> 依赖：无（本步骤是全部后续步骤的类型基础）

---

## 目标

在 shared 层建立产物域基础类型：`ContentBlock` 新增 `Artifact` 变体（消息流展示用）、`Message::assistant_artifact` 构造器、`Conversation` DTO 与 conversation entity 新增 `artifact_paths` 字段（DTO 侧先行，entity/迁移在步骤 2）；同时把所有 `ContentBlock` 的 exhaustive match 补齐 Artifact 分支——推理上下文构建处**过滤** Artifact 块（ADR-028 决策 6），展示处**保留**。

---

## 模块结构

```
src/shared/schema/
├── chat.rs        ← ContentBlock::Artifact 变体 + Message::assistant_artifact + Conversation.artifact_paths
├── artifact.rs    ← 产物域常量（WRITE_FILE_TOOL / ARTIFACT_EVENT_TYPE）+ 产物路径工具（方案 A 待确认）
src/shared/models/
└── chat.rs        ← conversation entity 增 artifact_paths: Vec<String>（字段先声明，列由步骤 2 迁移）
src/agent/
├── context/compactor.rs   ← estimate_content_block_tokens / serialize_history_for_summary 适配 Artifact（跳过）
├── provider/core.rs       ← convert_blocks_to_parts 过滤 Artifact 块（不进 LLM 上下文）
├── store.rs               ← model_to_message 过滤 Artifact 块（load_recent_messages 恢复路径）
├── tool/builtin/data.rs   ← resolve_workspace_path / is_safe_relative_path / 白名单 移出（方案 A）
└── cli/repl.rs            ← format_message 展示 Artifact 块（保留展示）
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

### 4. 产物域常量与路径工具（shared/schema/artifact.rs）

```rust
/// write_file 工具名（loop_engine 三动作检测 + media 路由白名单共用）
pub const WRITE_FILE_TOOL: &str = "write_file";
/// 单发产物事件的 event_type（ADR-028 决策 3，前端按 source + event_type 路由）
pub const ARTIFACT_EVENT_TYPE: &str = "artifact-file-written";
/// media 路由与 write_file 共用的产物类型白名单（md/json/html/ts/tsx/svg）
pub const MEDIA_ALLOWED_EXTENSIONS: &[&str] = &["md", "json", "html", "ts", "tsx", "svg"];

/// 解析工具/媒体路径——相对路径校验后拼 workspace 前缀；workspace 内绝对路径直接使用；越界返回 None
///（自 agent/tool/builtin/data.rs 下沉，方案 A 待用户确认；方案 B 则本项不落地，gateway 侧独立实现）
pub fn resolve_workspace_path(workspace: &Path, path: &str) -> Option<PathBuf> { ... }

/// 检查相对路径是否安全（不允许 `..` 越过 workspace 根；纯词法检查）
pub fn is_safe_relative_path(rel: &str) -> bool { ... }

/// 由工具调用参数推导 workspace 相对路径：
/// - 相对路径 → 原样（与工具参数一致）
/// - workspace 内绝对路径 → strip_prefix(workspace)
/// - 其他 → None（不登记产物）
pub fn workspace_relative_path(workspace: &Path, path: &str) -> Option<String> { ... }

/// 文件扩展名是否在 MEDIA_ALLOWED_EXTENSIONS 白名单内（media 路由 + write_file 共用）
pub fn is_allowed_artifact_extension(path: &str) -> bool { ... }
```

### 5. `Tool` trait 产物标记（agent/tool/trait.rs）

```rust
/// 是否为产物产出工具——完整成功后 LoopEngine 触发三动作（ADR-028 决策 5）
///
/// 默认 false（向后兼容）；`WriteFileTool` 重写为 true。
/// 用 trait 标记而非 loop_engine 硬编码工具名，未来产物工具可扩展（如 run_script 落盘文件）。
fn produces_artifact(&self) -> bool { false }
```

### 6. exhaustive match 适配（全部跳过/过滤 Artifact）

| 文件/函数 | 处理 | 理由 |
|-----------|------|------|
| `agent/context/compactor.rs` `estimate_content_block_tokens` | `ContentBlock::Artifact { path } => estimate_tokens(path)` | exhaustive match 编译要求；路径极短，按文本估算即可 |
| `agent/context/compactor.rs` `serialize_history_for_summary` | `ContentBlock::Artifact { .. } => continue`（同 Reasoning） | 产物路径不进摘要输入 |
| `agent/provider/core.rs` `convert_blocks_to_parts` | 过滤：`filter(|b| !matches!(b, ContentBlock::Artifact { .. }))` | ADR-028 决策 6：run 内新写入的 artifact 消息在 session.history 中，推理前必须剔除，否则 genai 序列化未知块类型报错 |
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

shared/schema/artifact.rs 路径工具（方案 A）
   ├─→ agent/tool/builtin/data.rs（write_file/read_file/ls_dir 复用）
   └─→ gateway media handler（步骤 5 复用，越界校验同一套）
```

---

## 设计要点

1. **Artifact 块放 shared/schema/chat.rs 而非 agent 层另建**：`ContentBlock` 是 agent 与 gateway 共用的消息领域类型（历史教训：master loop 曾在 agent 另建 Message 造成双套脱节）。artifact 消息要同时被 messages 表 JSONB 存储、gateway `MessageRecord` 回放、前端展示消费——只有扩展现有 shared 类型才能三处同源（复用优先决策树第 2/4 分支：shared 已有实现，直接扩展，无需新建）。

2. **决策 6 的过滤放两处（store 恢复路径 + provider 序列化路径）**：`load_recent_messages` 过滤保证跨 run 恢复的历史不含 Artifact 块；`convert_blocks_to_parts` 过滤保证**同一 run 内**新写入的 artifact 消息（已 `session.append`）在下一轮推理时不泄漏给 provider。两处缺一不可：只过滤前者，run 内第二轮推理就会带 Artifact 块；只过滤后者，恢复路径的 token 估算会虚高。

3. **展示处保留 Artifact 块**：`cli/repl.rs format_message` 与 gateway `MessageRecord` 不做过滤——artifact 消息的用途就是「前端展示 + 历史回放」（ADR-028 决策 6 原文），只有推理上下文两个入口过滤。

4. **`produces_artifact()` 用 trait 标记而非工具名字符串比较**：loop_engine 不硬编码 `"write_file"`，产物工具身份由工具自身声明（默认 false 零影响）；未来 `run_script` 等落盘工具要产出产物时只需重写该方法，三动作逻辑零改动。路径仍从 `args["path"]` 提取（write_file 的参数契约），相对路径推导收敛到 shared 的 `workspace_relative_path`。

5. **路径工具下沉待用户确认（方案 A/B）**：`resolve_workspace_path` / `is_safe_relative_path` 现为 `agent/tool/builtin/data.rs` 私有函数，gateway media 路由（步骤 5）需要同款越界校验，但 `gateway` 引用 `agent` 违反依赖方向红线（ARCHITECTURE.md §3.2）——按复用优先决策树第 3 分支必须询问用户：方案 A 下沉 `shared/schema/artifact.rs` 两边共用（推荐，与「复用工具层路径校验思路」ADR Q1 措辞一致）；方案 B gateway 独立实现（接受重复）。本步骤按方案 A 写伪代码，若用户选 B 则路径工具不落地，步骤 5 在 gateway 侧新建等价私有实现。

6. **白名单常量收敛到 `MEDIA_ALLOWED_EXTENSIONS`**：write_file 的 `ALLOWED_WRITE_EXTENSIONS`（`data.rs` 现私有）与 media 路由白名单是同一份产物类型集合，合并为 shared 常量一处定义，write_file 校验与 media 路由共用——避免两套白名单漂移（media 暴露了 write_file 写不出的类型等于白开一个口子）。

7. **`Conversation` DTO 与 entity 字段在步骤 1 先行声明**：DTO 与 entity 同步加 `artifact_paths` 字段（model_dto 宏逐字段映射要求两侧字段集一致），但 PG 列由步骤 2 迁移落地——步骤 1 只保证编译与类型层一致，DB 层在步骤 2 对齐。
