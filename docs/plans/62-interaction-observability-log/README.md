# 62：AI 交互可观测日志底座

> 依据：ADR-062（`decisions/062-interaction-observability-log.md`）

## 目标

新增单张日志表 `ai_interaction_logs`，把每次 LLM 推理的可观测全要素（完整系统提示词、请求消息坐标列表、思考、正文、工具调用、工具返回、失败原因）按"元素一行"落库，以 `(conversation_id, batch, turn, seq)` 追溯。旁路写入，失败仅 warn 不阻断推理。

**验证命令**：`cargo check`、`cargo test --lib`、`bash .workbuddy/skills/facai-selfcheck/scripts/selfcheck.sh`

## 步骤索引表

| 步骤 | 文件 | 内容摘要 | 依赖 |
|------|------|---------|------|
| 01 | `01-migration-and-entity.md` | 新实体 `shared/models/observability.rs` + 迁移建表 `ai_interaction_logs` + 2 条索引 | 无 |
| 02 | `02-store-writer.md` | store 旁路写方法族 `save_interaction_*`（失败由调用方 warn） | 01 |
| 03 | `03-loop-engine-wiring.md` | LoopEngine 四个写入点：REASON 前 / 响应后 / FEEDBACK / LLM 失败 | 02 |
| 04 | `04-contract-sync-tests.md` | spec database/migration 契约同步 + 单元测试 | 01–03 |

## 数据形状（实现基准）

- 表 `ai_interaction_logs`，`entity_base_with_tenant!` 四固定字段 + 业务字段：
  `conversation_id: i64`、`user_id: i64`、`batch: i32`、`turn: i32`、`seq: i32`、
  `role: String`（system/user/assistant/tool）、`entry_type: String`（system_prompt/request_messages/reasoning/text/tool_call/tool_result/error）、
  `content: serde_json::Value`（jsonb，不截断）、`model_name: Option<String>`。
- 索引：`idx_ai_interaction_logs_trace`（`conversation_id` + `batch` + `turn`）、`idx_ai_interaction_logs_user`（`tenant_id` + `user_id`）。
