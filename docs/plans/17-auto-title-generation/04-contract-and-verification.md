# 步骤 4：契约检查与验证

> 文件：无新增（检查 `spec/`）
> 依赖：[步骤 2](./02-loop-engine-integration.md)、[步骤 3](./03-tests.md)

---

## 目标

确认本次改动是否需要同步行为契约，并完成编译 / 测试 / 自检闭环。

---

## 契约检查

按 `coding-rule.md` §12 执行「检查义务」（强制动作）：

| 契约 | 结论 | 说明 |
|------|------|------|
| `spec/database-contract.md` | 无需更新 | `chat_conversations.title` 列已存在，无新增表/列 |
| `spec/api-contract.md` | 无需更新 | `Conversation.title` 字段与 `UpdateConversationRequest.title` 已存在，无新增接口 |
| `spec/agent-contract.md` | 视内容而定 | 若该契约记录了 run 边界行为，可考虑补一句「首个 batch 自动生成标题」，但非必须（title 属元数据维护，非核心 run 状态机） |

> 标题生成是「复用既有 title 字段 + 既有 update_title 路径」的旁路动作，不新增 schema / 接口 / 表，预期无确定性契约缺失。若 selfcheck 报告 WARN，按 `/facai-contract` 处理。

---

## 验证命令

```bash
# 1. 编译
cargo build

# 2. 单元测试
cargo test title
cargo test

# 3. 依赖方向红线（应全部无输出）
grep -rn -E "use crate::(agent|gateway|worker|cli)" src/shared/
grep -rn -E "use crate::shared::(config|schema|logger|auth)::" src/shared/config/ src/shared/schema/ src/shared/logger/ src/shared/auth/

# 4. 运行时主路径写入口红线（应无输出，checkpoint 调用除外）
grep -rn -E "\.save_msg\(|\.update_status\(|\.save_tool_execution\(" src/agent/loop_engine.rs

# 5. 全量自检（含契约自动修补）
bash .agents/skills/facai-selfcheck/scripts/selfcheck.sh --fast
```

---

## 验收标准

- [ ] `cargo build` 无错误
- [ ] `cargo test` 全绿（含新增 `title` 测试）
- [ ] 依赖方向红线命令无输出
- [ ] `update_title` 调用不在循环体内散落（仅 `generate_and_persist_title` 一处）
- [ ] selfcheck 无阻断性 ERROR；若出现契约 WARN 已按 `/facai-contract` 收口
