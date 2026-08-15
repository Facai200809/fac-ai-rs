# 步骤 5：编译验证与自检提交

> 文件：无新文件（仅执行验证 + 提交）
> 依赖：[步骤 3](./03-unit-tests.md)、[步骤 4](./04-contract-sync.md)（测试与契约已就绪）

---

## 目标

完成全量编译 + 单测 + 依赖红线自检，确认整个计划跑通后提交。验收命令：

```bash
cargo build                        # 全量编译通过
cargo test                         # 新增/更新单测全绿
bash .agents/skills/facai-selfcheck/scripts/selfcheck.sh --fast   # 依赖红线 + 契约同步通过
```

---

## 验收清单

- [ ] `cargo build` 无 error（新增 `use uuid::Uuid;` 无新依赖，uuid 已在 Cargo.toml）
- [ ] `cargo test` 全绿，重点确认：
  - `终止工具finish触发循环结束`（消息数 4→5 + 物化形态）
  - `finish物化消息发布text_message三段式事件`（新增）
  - `finish空summary跳过物化且不发事件`（新增）
- [ ] 依赖方向自检无越界（改动仅 `agent/` 内，预期零输出）：

```bash
grep -rn -E "use crate::(agent|gateway|worker|cli)" src/shared/
grep -rn -E "use crate::shared::(config|schema|logger)::" src/shared/config/ src/shared/schema/ src/shared/logger/
grep -rn "use crate::shared::db" src/shared/models/
grep -rn "use crate::shared::models" src/shared/db/
```

- [ ] 唯一写入口红线无散落（终止块只经 `persist_step`，无 `save_msg` 直调）：

```bash
grep -rn -E "\.save_msg\(|\.update_status\(|\.save_tool_execution\(" src/agent/loop_engine.rs
```

- [ ] AG-UI 合规：无自创事件 type、无 `THINKING_*`（本计划复用既有 TEXT_MESSAGE 三段式，预期无新增）：

```bash
grep -rni 'thinking_' src/shared/schema/agui.rs src/agent/provider/stream_sink.rs
```

- [ ] 契约同步：selfcheck 契约项通过（步骤 4 已同步 agent-contract.md）

---

## 提交说明

提交信息建议：

```
fix(agent): finish 终止路径落库补全 + summary 物化与 TEXT_MESSAGE 事件 (ADR-027)

- 终止工具块补 StepEnd checkpoint，finish 轮 assistant/tool_result 全量落库
- summary 物化为独立 assistant text 消息（OutputTruncator 截断，空 summary 跳过）
- 物化消息发布 TEXT_MESSAGE_START→CONTENT→END 三段式事件（独立 messageId）
- 同步 agent-contract.md §1/§3/§9；更新 finish 工具描述
- 新增/更新 loop_engine 单测（消息数 + 事件断言 + 空 summary 回归）
```

---

## 设计要点

1. **验证命令与 README「目标」对齐**：本计划验收口径 = `cargo test`（单测锁定行为）+ selfcheck（红线 + 契约）。不引入 e2e 冒烟（finish 落库走既有 `checkpoint()`，无新 SQL/新表，集成测试面已覆盖）。

2. **自检命令来自 `ARCHITECTURE.md` §3.3 与 `coding-rule.md` §9/§10.5**：逐一跑通确认零越界、零散落写入口、零 AG-UI 违规——这是计划质量检查清单「验收方式明确」的落地。

3. **提交信息标注 ADR-027**：项目约定「决定自己造轮子须在 commit 说明给依据 / 变更关联 ADR」，本提交关联 ADR-027，说明「为何物化而非只补落库」的依据来源。

4. **若 selfcheck 报确定性契约缺失**（如新术语未登记到 spec 清单）：由 selfcheck 幂等自动修补（`coding-rule.md` §12.3）；非确定性 WARN 交由 facai-contract 处理，不手工绕过。
