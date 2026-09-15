# 用户文件上传分析功能实现计划

## Context（背景）

用户希望通过前端上传文件给 AI 分析。目标流程：

1. 前端先调「上传接口」，把文件上传到会话工作空间目录 `{workspace_root}/conv-{conversation_id}/uploads/<文件名>`，拿到 workspace 相对路径（如 `uploads/xxx.md`）。
2. 对话时调 `POST /chat`，在 messages 中传带文件引用的消息（AG-UI content blocks 格式），让 AI 调已有的 `read_file` 工具读取该文件进行分析。

**用户已确认的决策：**
- **仅引用路径**：消息里只存文件相对路径，不嵌入内容。AI 通过已有 `read_file` 工具（path 为 workspace 相对路径）读取。转 LLM 上下文时把 file 块变成提示文本引导模型调用 `read_file`。
- **AG-UI content blocks**：`AguiMessage.content` 从 `Option<String>` 改造为块数组，形如 `[{type:"text",text:"..."},{type:"file",path:"uploads/xxx.md"}]`，并保持对旧纯字符串格式向后兼容。
- **存放到 uploads/ 子目录**。

## 复用点（不要重复造轮子）

- 消息核心模型 `ContentBlock`（serde tagged enum）：[chat.rs](file:///Users/worker/Workspace/rust/fac-ai-rs/src/shared/schema/chat.rs#L25-L63)，已有 `text/tool_use/tool_result/reasoning/artifact` 变体。
- AG-UI 输入 `AguiMessage`：[agui.rs](file:///Users/worker/Workspace/rust/fac-ai-rs/src/shared/schema/agui.rs#L313-L321)。
- POST /chat handler + `extract_input_text` + `Message::user` 持久化：[chat.rs](file:///Users/worker/Workspace/rust/fac-ai-rs/src/gateway/handler/business/chat.rs#L41-L159)。
- LLM 上下文注入点 `convert_blocks_to_parts`（Artifact 块被 filter 剔除）：[core.rs](file:///Users/worker/Workspace/rust/fac-ai-rs/src/agent/provider/core.rs#L723-L756)。
- 路径越界防护 `resolve_workspace_path` + `is_safe_relative_path` + `file_suffix` + `format_file_size`：[artifact.rs](file:///Users/worker/Workspace/rust/fac-ai-rs/src/shared/schema/artifact.rs#L58-L138)。
- 扩展名白名单 `is_allowed_artifact_extension` / `ALLOWED_ARTIFACT_EXTENSIONS`：[artifact.rs policy](file:///Users/worker/Workspace/rust/fac-ai-rs/src/shared/policy/artifact.rs#L14-L26)。
- 会话归属校验 `validate_conversation_ownership` + 管理员豁免（对齐 media）：[chat.rs](file:///Users/worker/Workspace/rust/fac-ai-rs/src/gateway/handler/business/chat.rs#L306-L326)、[media.rs](file:///Users/worker/Workspace/rust/fac-ai-rs/src/gateway/handler/business/media.rs#L35-L82)。
- multipart 上传模板：`skill::upload_skill`（axum Multipart / next_field / 落盘）。
- 独立 axum 路由与 OpenAPI 存根模式：[router.rs](file:///Users/worker/Workspace/rust/fac-ai-rs/src/gateway/router.rs)。

## 实现步骤

### 步骤 1：`ContentBlock` 新增 `File` 变体（[chat.rs](file:///Users/worker/Workspace/rust/fac-ai-rs/src/shared/schema/chat.rs)）

```rust
File {
    /// workspace 相对路径（如 "uploads/xxx.md"）
    path: String,
},
```
- 保持 `#[serde(tag="type", rename_all="snake_case")]`，序列化为 `{"type":"file","path":"uploads/xxx.md"}`。
- serde 对新增变体默认跳过未知类型，旧 JSONB 数据不受影响。
- Rust exhaustive match 会在编译期强制所有 match 覆盖，遗漏即编译失败（安全）。

### 步骤 2：`AguiMessage.content` 支持块数组（[agui.rs](file:///Users/worker/Workspace/rust/fac-ai-rs/src/shared/schema/agui.rs#L313-L321)）

`content` 从 `Option<String>` 改为 `Vec<ContentBlock>`（需 `#[serde(default)]` 处理缺省），配一个 `#[serde(deserialize_with)]` 自定义反序列化，用 `#[serde(untagged)]` 枚举分发：
- `String(s)` → 包装为 `vec![ContentBlock::Text{text:s}]`（空串 → 空 Vec）
- `Vec<ContentBlock>` → 原样

旧客户端纯字符串请求保持兼容。需 `use crate::shared::schema::chat::ContentBlock`。

### 步骤 3：chat_run 提取与持久化改造（[chat.rs](file:///Users/worker/Workspace/rust/fac-ai-rs/src/gateway/handler/business/chat.rs)）

- **`extract_input_text`**：改为从末条 user 消息的 `content: Vec<ContentBlock>` 中合并全部 `Text` 块文本（join `\n`），`File` 块忽略。仍用于填充 `agent_run_jobs.input_text`，worker 语义不变。
- **用户消息持久化**：不再用 `Message::user(text)` 单 Text 构造，而是直接取末条 user `AguiMessage.content`（已是 `Vec<ContentBlock>`，含 text+file 块）构造 `Message { role: User, content: blocks, batch, turn: None }` 落盘。这样 File 块完整序列化进 `chat_messages.content` JSONB。
- 关键：消息来自 DB 历史（现有机制），`input_text` 仅作 job 展示字段，worker 逻辑不变。纯 File 无 Text 时 `input_text = None`，但 Message 仍落盘。

### 步骤 4：`convert_blocks_to_parts` 处理 File 块（[core.rs](file:///Users/worker/Workspace/rust/fac-ai-rs/src/agent/provider/core.rs#L723-L756)）

- File 块**不过滤**（区别于 Artifact），映射为提示文本：
  ```rust
  ContentBlock::File { path } => ContentPart::Text(
      format!("[用户附带了文件: {path}，请使用 read_file 工具读取该文件内容后进行分析]")
  ),
  ```
- 更新紧邻的 `unreachable!` 只保留 Artifact。
- `extract_text`（system）只取 Text 块，File 自动忽略，无需改。

### 步骤 5：上传 handler（新建 [upload.rs](file:///Users/worker/Workspace/rust/fac-ai-rs/src/gateway/handler/business/upload.rs)）

`POST /upload/{conversation_id}`，multipart/form-data，字段 `file`（单个文件）。

流程（严格复用现有安全逻辑）：
1. 归属校验：复用以 `validate_conversation_ownership` 同语义（tenant 隔离 + 软删 + user 归属，管理员豁免对齐 [media.rs](file:///Users/worker/Workspace/rust/fac-ai-rs/src/gateway/handler/business/media.rs#L48-L56)）。
2. 目标目录：`PathBuf::from(&state.workspace_root).join(format!("conv-{conversation_id}")).join("uploads")`，`create_dir_all`。
3. 解析 multipart：找第一个带文件名的字段；清洗文件名（仅保留 basename，防路径注入）。
4. 安全校验：
   - 类型白名单 `is_allowed_artifact_extension`（复用 [policy/artifact.rs](file:///Users/worker/Workspace/rust/fac-ai-rs/src/shared/policy/artifact.rs#L14-L26)）。
   - 大小上限：建议硬编码 10MB，超限 422。
   - 路径越界：最终相对路径 `"uploads/{clean_name}"` 经 `resolve_workspace_path` 校验。
5. 重名处理：已存在则追加短随机后缀（`{name}_{rand8}{ext}`），避免覆盖。
6. 落盘 + 用 `format_file_size` 计算大小。
7. 返回 `UploadFileResponse { path: "uploads/xxx.md", filename, size }`。

响应 DTO 定义在 chat.rs（或本文件）并 `ToSchema`：
```rust
#[serde(rename_all = "camelCase")]
pub struct UploadFileResponse { pub path: String, pub filename: String, pub size: String }
```

### 步骤 6：路由 + OpenAPI（[router.rs](file:///Users/worker/Workspace/rust/fac-ai-rs/src/gateway/router.rs)）

- `build_router` 注册 `router.route("/upload/{conversation_id}", axum::routing::post(upload::upload_file))`。
- 按 `/skill/upload` 模式新增 `#[utoipa::path]` 存根函数 `upload_file_doc`，并入 `FallbackOpenApi`（paths + `components(schemas(UploadFileResponse))`），`build_openapi` 中的 `fallback_openapi()` 自然合并。
- `tag = "upload"`。

### 步骤 7：契约与决策文档同步

- 新建 ADR：`decisions/053-user-file-upload-analysis.md`，记录上述 5 项决策。
- 更新 `spec/api-contract.md`：`AguiMessage.content` 新格式说明 + 新增「用户文件上传」接口段落。
- 若 `agent-contract.md` 有 ContentBlock 枚举说明，需同步补充 File 变体语义（不进上下文、转提示文本）。

### 步骤 8：测试

**单元（归口 `src/test/unit/`）**：
- `ContentBlock::File` serde round-trip + 混合块反序列化。
- `AguiMessage` 新旧格式兼容（字符串→单 Text；数组→多块；空串→空）。
- `extract_input_text` 多块合并 Text、忽略 File。
- `convert_blocks_to_parts` 将 File 转提示文本。

**集成（必须登记 `src/test/integration/mod.rs`）**：
- `upload_smoke.rs`：建会话 → 上传 → 验证落盘位置与返回 path → 调 `/chat` 发含 file 块消息 → 验证 DB message.content 含 File 块。

## 验证方式（端到端）

- `cargo check` / `cargo test --lib` 全绿。
- `cargo run -- gateway gen-doc` 检查 openapi.json 含 `/upload/{conversation_id}`。
- 手工：curl 上传文件 → 拿 path → `POST /chat` 带 `[{type:"text",text:"分析"}, {type:"file",path:"uploads/x.md"}]` → 确认 AI 收到提示并调 read_file → 输出分析。
- 回归：旧客户端纯字符串 `content` 请求仍正常。

## 风险

- File 块勿与 Artifact 一并过滤（已踩坑点）——单元测试覆盖。
- 纯 File 无 Text 时 `input_text=None`，确认 worker 不依赖 input_text 注入用户消息（现状消息来自 DB 历史，安全）。
- untagged 反序列化需统一处理缺省字段，避免旧客户端省略 content 时报错。