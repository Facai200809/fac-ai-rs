# 04 契约同步与测试

## 契约（spec/）

- `database-contract.md`：表清单登记 `ai_interaction_logs`（多租户，字段说明 + ADR-062）；索引清单登记 2 条索引。
- `migration-contract.md`：登记 `m20261110_000001`。
- 检查 `agent-contract.md` 是否涉及 loop 行为语义（旁路写入不改对外行为，预期无需改）。

## 测试（归口 `src/test/`）

- 单元：`InteractionLogEntry` 各构造器的 content jsonb 形状（system_prompt / request_messages / tool_call / tool_result / error）。
- 集成（可并入既有 store 相关集成测试）：`save_interaction_logs` 落库后按 conversation_id 查询可读回、seq 顺序正确；单条失败不阻断后续条目。

## 自检

`bash .workbuddy/skills/facai-selfcheck/scripts/selfcheck.sh`（含 cargo check / 契约同步 WARN 订正）。
