# 步骤 08：测试与验收

> 文件：`src/test/unit/`（agentdef / gateway::agent / migration）
> 依赖：[步骤 01](./01-db-entities-migration.md) ~ [步骤 07](./07-engine-integration.md)
> 契约：跑通 `facai-selfcheck`（含 §行为契约同步自动修补）

---

## 目标

为整个 agent 资源资产模型补齐测试，并跑通全量验收，确保行为契约（database-contract / api-contract / agent-contract §12 / auth-contract）已同步。

---

## 测试清单

| 层级 | 用例 | 归口文件（`src/test/unit/`） |
|------|------|------|
| 迁移 | 空库建 3 表 + 加列成功；存量行 owner=0/visibility='tenant' 正确 | `migration_agent_def.rs` |
| Entity/DTO | `Visibility.to_db_str/from_db_str` 往返；`AgentMeta` 序列化 | `agentdef.rs` |
| 装配查询 | `resolve_def`：绑定 skill 跨租户定位原本、mcp 绑定集返回、agent 禁用→None | `agentdef.rs` |
| 运行时拷贝 | 拷贝整目录进 `.agents/skills/{name}`；源覆盖目标（跟随式更新）；`source.json` 写入；单 skill 失败跳过 | `agentdef.rs` |
| mcp 绑定装配 | 绑定集只装配清单内 server；未绑定沿用 tenant 全量 | `agentdef.rs` / `mcp.rs` |
| engine 整合 | conversation.agent_id Some/None 两路装配差异；agent 覆盖 budget/system_prompt | `engine_binding.rs` |
| gateway | agent CRUD + bind/unbind + 可见性门槛（skill Global 可绑、mcp Global→422、越权→403） | `gateway_agent.rs` |
| 可见性 | skill 三种可见性枚举到 `enabled` 装配的映射 | `agentdef.rs` |

`selfcheck` 自动修补：新增 `agent_defs` / `agent_skill_bindings` / `agent_mcp_bindings` 表名与迁移 `m20260822_000001_agent_definitions` 会按确定性缺失自动补入 spec 清单；装配行为变化（绑定集 vs tenant 全量）需人工对照 `agent-contract.md §12.3` 语义确认。

---

## 验证命令

```bash
cargo test              # 全部单测
cargo clippy            # 无新增告警
bash .agents/skills/facai-selfcheck/scripts/selfcheck.sh --fast   # 契约同步 + 依赖红线
```

---

## 设计要点

1. **契约同步是验收前置**：`spec/database-contract.md`（三新表 + 两表加列 + conversation.agent_id）、`spec/api-contract.md`（agent/bind/visibility 端点）、`spec/auth-contract.md`（owner/租户隔离）须与实现一致；`agent-contract.md §12` 已随 ADR 落成，本轮仅需在校验中二次确认措辞与代码路径吻合。
2. **确定性 vs 语义变化分治**：表/迁移名由 selfcheck 自动补；装配语义（绑定集）这类非确定变化靠人工确认，本步骤列出逐条核查项。
3. **降级路径全覆盖**：agent 禁用 / skill 拷贝失败 / mcp 装配失败三种降级各自有断言（不阻断 agent-loop，退化为无绑定行为）。

---

## 验收通过标准

- 上述测试全绿；`selfcheck --fast` 无新增 WARN（删除/确认 §12 语义项）。
- 手工回归：一条未绑定 agent 的存量对话行为与改动前完全一致（后向兼容红线）。