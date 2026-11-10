---
name: facai-bug-fix
description: 依据 conversationId 交叉核对数据库（dbx 的 facai-pg.facai）、运行日志（logs/mas.log）与会话工作目录（workspace/conv-{id}）定位并排查 bug。当用户给出一个 conversationId 要求查日志、查库、定位 bug、排查会话异常，或调用 /facai-bug-fix 时使用。
---

# FacAI 会话 Bug 定位

根据给定的 `conversationId`，沿「日志 → 数据库 → 工作目录」三条证据链路交叉定位会话异常源头，给出可复现、带证据的根因分析。

## 输入

- `conversation_id`：必填，会话主键（雪花 BIGINT，字符串或整数均可）。
- 可选：已知报错信息 / 期望行为 / 时间区间，用于缩小定位范围。

## 证据链路（三路并行收集再交叉）

### 1. 运行日志（项目 `logs/mas.log`）

- 日志位于项目根目录 `logs/mas.log`，按天轮转（`tracing_appender::rolling::daily(LOG_DIR, "mas.log")`），跨天需同时看 `logs/mas.log.YYYY-MM-DD` 与 `logs/mas.log`。
- 搜索 conversation_id：`grep "<conversation_id>" logs/mas.log*`（细化：按级别 `ERROR`/`WARN`、按 `conversation_id=` 或 `conv-`、按模块名）。
- 仅在不关心 id、需要看整条时间线时按时间戳 `grep "YYYY-MM-DD HH"` 过滤；日志含日志目标（`sys_agent_logs` 与之互补）。
- 定位报错上下文：取命中行前后若干行还原调用链，记录 `文件:行号`。

### 2. 数据库（dbx 连接 `facai-pg`，库 `facai`）

通过 `dbx_execute_query` 执行查询（connection_name=`facai-pg`，database=`facai`），按需先 `dbx_list_connections` 确认连接存在。核心表与查询（时间戳均为 UTC 毫秒 BIGINT）：

| 数据 | 表 | 关键查询 |
|------|----|----------|
| 会话元信息 | `chat_conversations` | `SELECT * FROM chat_conversations WHERE id = <id>`（`status` 值域见 `spec/database-contract.md` §5：`active/running/waiting/completed/budget_exhausted/stopped`；`artifacts` 为会话产物索引 JSONB） |
| 语义消息 | `chat_messages` | `SELECT id, role, content, token_count, batch, turn, created_at FROM chat_messages WHERE conversation_id=<id> ORDER BY created_at` |
| 工具调用审计 | `agent_tool_executions` | `SELECT tool_name, args, result_summary, is_error, duration_ms, batch, turn FROM agent_tool_executions WHERE conversation_id=<id> ORDER BY created_at`（重点看 `is_error=true`） |
| checkpoint 快照 | `agent_run_snapshots` | `SELECT status, batch, turn, total_turns, cost_cny FROM agent_run_snapshots WHERE conversation_id=<id>`（每会话仅一份最新，含 state JSONB 现场） |
| 队列任务 | `agent_run_jobs` | `SELECT status, job_type, error_message, claimed_at, completed_at FROM agent_run_jobs WHERE conversation_id=<id> ORDER BY created_at`（`status`：pending/claimed/completed/failed；`error_message` 往往直接给根因） |
| agent 日志落库 | `sys_agent_logs` | `SELECT level, module, message, created_at FROM sys_agent_logs WHERE conversation_id=<id> ORDER BY created_at` |
| 挂起决策 | `agent_resume_decisions` | 若状态 `waiting`，查 `SELECT action, mode, value FROM agent_resume_decisions WHERE conversation_id=<id>` |

查询注意：`MAX 100 行`；补 `LIMIT` 与排序；`deleted_at IS NULL` 软删过滤需自行加（原生 SQL 不自动过滤）。

### 3. 会话工作目录（`workspace/conv-{conversation_id}/`）

- 隔离目录规则：`{workspace_root}/conv-{conversation_id}/`（`src/agent/session.rs` `derive_workspace`），workspace_root 取自配置 `agent.workspace`（默认项目下 `workspace/`）。
- 用 `ls` 确认 `workspace/conv-<id>/` 存在；`chat_conversations.artifacts` 中的 `path` 即目录内相对路径，逐一 `ls`/`read` 产物文件。
- 会话级技能副本位于 `.agents/skills/` 子目录；产物脚本（`.ts/.tsx/.py`）按需静态检查定位执行逻辑错误。

## 交叉定位方法论

1. **先看队列收口**：`agent_run_jobs` 的 `status` 与 `error_message` 通常最先给出结论（failed / stale recovery / error_message）。
2. **再看状态机**：`chat_conversations.status` 结合 `agent_run_snapshots.status` 判断是正常终态还是卡死（`running` 且无未收口 job = 异常残留，见契约 §5）。
3. **对齐时序**：把 logs 时间戳、`agent_tool_executions`/`chat_messages` 的 `created_at` 按时间线拼起来，定位「第一个出错点」而非堆砌所有异常。
4. **分层归因**：区分「外部 LLM/MCP 报错」「工具执行报错（is_error）」「队列/进程崩溃」「状态机卡死」四类根因，各自给出证据（`文件:行号` / 表名 + 行数据 / SQL 查询结果）。
5. **日志与 DB 交叉**：日志 `sys_agent_logs`/`logs` 与库表数据互证，单边结论不可信。

## 汇报格式

```
会话：<conversation_id>（status=...，绑定 agent=...）
证据：
- 日志：logs/mas.log 命中 <级别>@<文件:行号>：<原文>
- 数据库：<表> <关键字段/行摘要>；agent_run_jobs.error_message=...
- 工作目录：workspace/conv-<id>/<path> 产物状态
根因：<一句话结论>（属 <外部/工具/队列/状态机> 类）
证据链：<日志行 → 库表字段 → 目录产物 的因果闭环>
修复建议：<确定性修复点，含配置/代码定位 文件:行号>
```

## 边界

- 本技能只做**定位与分析**，不做代码自检/契约同步（交 `/facai-selfcheck`、`/facai-contract`）。
- 无明确根因时输出「待确认」与补充排查方向，不臆断。
- 数据库连接缺失 / 权限不足时，尝试 `dbx_list_connections` 确认连接名，必要时走 MCP 授权流程。