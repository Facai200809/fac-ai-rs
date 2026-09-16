# ADR-053：用户文件上传与文件引用消息

> **状态**：Accepted
> **日期**：2026-09-15
> **取代**：无
> **被取代**：无
> **关联决策**：028（Artifact 块决策）、043（策略清单）、044（写入/展示白名单）、014（gateway 异步调度）

---

## 背景与问题

- 用户希望直接上传文件（如报告、数据、Markdown）让 AI 进行分析，但目前系统没有「上传文件 → 让 AI 读取」的链路：前端无法把本地文件送进会话工作空间，`POST /chat` 的 `AguiMessage` 也仅支持纯文本。

## 决策

1. **新增上传接口** `POST /upload/{conversation_id}`（multipart，字段 `file`，单个文件）：鉴权（JWT）+ 会话归属校验（对齐 `/media`，管理员豁免）后，将文件落盘到 `{workspace_root}/conv-{conversation_id}/uploads/`，返回 workspace 相对路径（如 `uploads/report.md`）。
2. **文件内容仅引用路径**：消息的 file 块只存相对路径，**不嵌入内容**。构建 LLM 上下文时把 file 块转成提示文本，引导模型调用既有 `read_file` 工具读取分析。可分析能力受 read_file 的 UTF-8 读入与 10KB 截断限制。
3. **wire 格式对齐 AG-UI content blocks**：`AguiMessage.content` 从 `Option<String>` 改造为块数组 `Vec<ContentBlock>`，接受 `[{type:"text",...},{type:"file",path:"..."}]`；新增 `ContentBlock::File { path }` 变体（序列化 `{"type":"file","path":"..."}`）。**旧纯字符串格式向后兼容**（serde untagged 分发：字符串 → 单 Text 块）。
4. **File 块不进上下文而是转提示**：区别于 Artifact 块（ADR-028 决策 6 在 `convert_blocks_to_parts` 中被过滤），File 块**必须进入** LLM 上下文，映射为 `[用户附带了文件: {path}，请使用 read_file 工具读取该文件内容后进行分析]`。
5. **安全复用**：扩展名白名单复用 `ALLOWED_ARTIFACT_EXTENSIONS`（`is_allowed_artifact_extension`，写入口径）；路径越界防护复用 `resolve_workspace_path`；10MB 单文件上限；重名追加雪花 ID 后缀防覆盖。
6. **落库原样 + 路径提示仅进 LLM 提示词**：前端**不强制**带 text 块。`messages` 表**保存原始块原样**（file 引用 + 用户 text，不掺拼接文本——避免前端展示出现系统提示泄漏与重复）。`job.input_text`（worker 的 `effective_input`，即发给 LLM 的提示词）在派生时自动补齐：已有 text 块 → 拼接 `用户上传文件在：{路径}`；无 text 块（缺省）→ 兜底 `用户传了个文件在{路径}但是什么都没说`。补齐后 `input_text` 非空（纯 file 消息 → `has_input` → batch 语义完整）。
7. **uploads/ 目录不计产物**：workspace walker（`collect_artifact_files`）排除 `uploads/` 目录——用户上传输入材料非 agent 产物，避免产物列表污染。

### 备选方案对比

| 备选方案 | 优点 | 缺点 | 结论 |
|---------|------|------|------|
| 内容嵌入消息（File 块转成文件内容文本） | 模型必定"看得到"内容 | 大文件撑爆上下文；二进制不可注入 | 放弃 |
| 仅引用路径（模型调 read_file） | 轻量、对二进制稳妥 | 依赖模型主动调工具 | 采纳 |
| messages 内容全量替换为块数组 | 更贴近 AG-UI 官方 | 破坏现有 input_text 提取与旧客户端 | 放弃（用 untagged 兼容） |
| 文件存 workspace 根目录 | 路径更短 | 与 agent 产物重名风险 | 放弃（用 uploads/ 子目录） |

## 理由

1. 与既有架构一致：复用 Artifact 的消息块模型、路径/白名单工具、/media 归属校验，改动最小。
2. 仅引用路径避免上下文膨胀，把"如何读大文件/二进制"的决策交给 LLM + 现有 read_file 工具，实现最轻且可演进。
3. untagged 兼容反序列化保证旧客户端零破坏，前端仅对新场景适配。
4. uploads/ 子目录与 agent 自产文件隔离，重名不互踩。

## 正面后果

- 用户可上传文件让 AI 分析，补齐"本地文件工件 → 会话工作空间 → 模型读取"的关键闭环。
- File 块复用消息模型与历史持久化，天然支持多轮回溯与摘要压缩（压缩时以 `[用户附带了文件: {path}]` 保留引用语义）。

## 负面后果与缓解

- read_file 仅 UTF-8 读入 + 10KB 截断：二进制/超大文件无法完整分析。缓解：提示文本引导模型调用 read_file；后续可扩展专用解析工具。
- 白名单含 pdf/docx/xlsx 等二进制；当前 read_file 读不了这些。缓解：短期内用户传文本类（md/csv/json 等）分析；白名单与 read_file 能力差异留待后续对齐。
- untagged 反序列化对 `content: null` 会失败（属客户端 bug，预期）。

---

## 修订记录

| 日期 | 变更摘要 |
|------|---------|
| 2026-09-15 | 初次建档 |
| 2026-09-15 | 补决策 6（文件路径提示自动补齐）与决策 7（uploads/ 不计产物） |
| 2026-09-16 | 修订决策 6：落库改存**原始块原样**（前端展示不掺拼接文本），路径提示仅进 `input_text`（LLM 提示词）；`user_input_in_history` 幂等判定改按 batch 坐标（文本匹配因拼接必然失配） |