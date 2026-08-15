# 步骤 8：行为契约同步 + 编译验证 + 提交

> 文件：`spec/agent-contract.md`、`spec/database-contract.md`、`spec/api-contract.md`、`spec/auth-contract.md`、`spec/migration-contract.md`
> 依赖：全部步骤（行为语义已定，收口验证）
> 执行方式：契约更新经 `/facai-contract` 技能（冲突检查 + 按 ADR-028 语义直接更新 + 验证闭环）
> 决策依据：ADR-028（Accepted，Q1-Q4 全部定稿——契约同步有明确依据，`coding-rule.md` §12.2 直接更新，无需询问）

---

## 目标

让 spec/ 五件套反映 ADR-028 新行为（media 路由 / artifact_paths 列 / 单发产物事件 / write_file 三动作 / ArtifactSink 废弃），并完成编译、测试、selfcheck 全链路验证后提交。属「有行为变化且有明确依据（ADR-028 Accepted）→ 直接更新，无需询问」（`coding-rule.md` §12.2）。

---

## 待同步内容

### 1. `spec/agent-contract.md`

| 位置 | 同步内容 |
|------|---------|
| §流式事件类型（AgentStreamEvent）L350 附近 | `Custom` 事件补充产物新约定：`source = "artifact"` + `event_type = "artifact-file-written"` + `payload = { path }`（单发、非三段式，ADR-028 决策 3）；与旧 ArtifactSink DSL 三段式事件在 event_type 上区分 |
| §AG-UI wire 事件映射 L386 附近 | `Custom → RAW` 行补充 artifact-file-written 示例：`RAW { event: { type: "artifact-file-written", path }, source: "artifact" }` |
| §ArtifactSink 段落（L409~L416 附近） | 状态改为「**已废弃（ADR-028）**」：agent 启动不再装配 ArtifactSink 装饰器（直连 RedisStreamSink）；代码与 `agent_artifact_rules` 数据保留；旧 DSL 三段式产物事件不再发出 |
| §write_file 工具行为 / 持久化动作表（L465 附近） | 新增 MUST：write_file 完整成功后三动作——① 立即发单发 `artifact-file-written` 事件（路径为 workspace 相对路径）；② messages 表插入 `role: assistant, content: [{type:"artifact", path}]`（与轮次同坐标）；③ conversations.artifact_paths 追加一条（随 StepEnd checkpoint 同事务，SSE 事件仍即时） |
| 新增「artifact 消息不进 LLM 上下文」约束 | 构建推理上下文（load_recent_messages / provider 序列化）**MUST** 过滤 Artifact 块（ADR-028 决策 6） |
| §9 工具清单 `write_file` 行 | 行为描述补充：完整成功后登记产物（事件 + 消息 + artifact_paths） |

### 2. `spec/database-contract.md`

- `chat_conversations` 表清单行（L99）追加列：`artifact_paths`（`text[]`，默认空数组，会话级产物路径索引，ADR-028 决策 2）
- 索引/约束章节检查：无需新索引（产物索引仅整列追加读取，无查询维度）

### 3. `spec/api-contract.md`

- 新增端点：`GET /media/{conversation_id}/{path}`（产物文件下载；JWT 鉴权 + 会话归属 + 路径越界 + 类型白名单；404 不泄露路径存在性）
- `GET /conversation` / `GET /conversation/{id}` 响应体 `Conversation` DTO 新增 `artifact_paths: string[]` 字段

### 4. `spec/auth-contract.md`

- `/media` 归属校验语义：非公开路径（需 JWT）；会话归属（tenant_id + user_id，管理员豁免）；路径越界 / 白名单外一律 404——与既有「认证 + 归属」契约模式对齐

### 5. `spec/migration-contract.md`

- 新增迁移登记：`m20260816_000001_artifact_paths`（chat_conversations 加列）

---

## 验证与提交

```bash
# 1. 编译
cargo build

# 2. 单测（新增/更新用例全绿）
cargo test --lib

# 3. 依赖方向红线自检（应全部无输出）
grep -rn -E "use crate::(agent|gateway|worker|cli)" src/shared/
grep -rn -E "use crate::shared::(config|schema|logger)::" src/shared/config/ src/shared/schema/ src/shared/logger/
grep -rn "use crate::shared::db" src/shared/models/
grep -rn "use crate::shared::models" src/shared/db/

# 4. 运行时主路径不得散落写入口（应无输出，checkpoint 调用除外）
grep -rn -E "\.save_msg\(|\.update_status\(|\.save_tool_execution\(" src/agent/loop_engine.rs

# 5. 决策索引完整性（应无输出）
ls decisions/*.md | grep -v TEMPLATE | grep -v README | while read f; do grep -q "$(basename $f)" decisions/README.md || echo "未登记索引: $f"; done

# 6. 行为契约同步 + 代码自检（含确定性缺失自动修补）
bash .agents/skills/facai-selfcheck/scripts/selfcheck.sh --fast

# 7. 提交（若契约同步产生 spec 改动，与本计划一起或独立契约 commit，按仓库惯例）
git add docs/plans/20-artifact-file-transmission/ src/ spec/ decisions/
git commit -m "docs(plan): 产物文件传输一期实现计划——media 路由/artifact_paths/单发事件/旁路停用 (ADR-028)"
```

---

## 调用关系

```
ADR-028（Accepted，语义已定稿）
   │  依据
   ▼
/facai-contract 技能
   ├─ 冲突检查：agent-contract / database-contract / api-contract / auth-contract / migration-contract
   ├─ 直接更新：上述 5 处（有明确依据，无需询问）
   └─ 验证：selfcheck 契约同步项通过（无非确定性缺失 WARN）
```

---

## 设计要点

1. **直接更新而非询问**：ADR-028 状态 Accepted、Q1-Q4 全部定稿、行为语义明确，属 `coding-rule.md` §12.2「有行为变化且有明确依据 → 直接更新」；无「临时想法 / 违背既有契约」的不确定项，不触发询问分支。

2. **契约只写 MUST 行为不写实现**：`spec/` 记录「write_file 成功三动作」「artifact 消息不进上下文」「ArtifactSink 不再装配」等行为契约；`register_written_artifact` / `workspace_relative_path` / `delta_artifacts` 等实现细节归 `docs/plans/`（facai-contract 方法论，参照计划 19 步骤 4 同款口径）。

3. **media 路由契约对齐既有模式**：`/chat` 走「裸 axum 路由 + OpenAPI 存根」先例，media 同款登记进 api-contract；鉴权契约沿用 auth-contract 既有「认证 + 归属」章节模式，不新增框架概念。

4. **验收口径**：① `cargo build` 零错误（含 sea-orm postgres-array feature 解析）；② `cargo test --lib` 全绿（三动作 / checkpoint 追加 / 路径 / 翻译 / 序列化）；③ selfcheck 依赖红线与契约同步全过（确定性缺失自动修补）；④ 手测（可选）：迁移执行 → 跑一轮含 write_file 的 run → redis 上出现单发 RAW 事件 → `GET /media/{id}/data.json` 返回文件内容。提交时附 ADR-028 引用。
