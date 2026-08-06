# 步骤 8：写入口收口 + 集成验证

> 文件：`src/agent/loop_engine.rs` + `src/agent/store.rs` + 全量测试
> 依赖：[步骤 3](./03-loop-checkpoint-integration.md)、[步骤 5](./05-resume-flow.md)、[步骤 6](./06-phase-injection.md)、[步骤 7](./07-toolgate-interception.md)
> 对应契约：`coding-rule.md` §10.1 / §10.5、`agent-contract.md` §7

---

## 目标

- 删除 LoopEngine 主路径的全部散落持久化调用，持久化**只**经 `checkpoint()` 发生。
- 全量回归 + 端到端手工闭环，确认演进重构无回归。

## 模块结构

```
src/
├── agent/loop_engine.rs   ← [改] 删除 save_msg/update_status/save_tool_execution 直调
├── agent/store.rs         ← [改] 公开面收敛（旧方法标注"网关/测试用"）
└── test/unit/             ← [改] 全量回归 + 运行时边界用例
```

## 核心定义

```rust
// ── loop_engine.rs（收口后的持久化点）──
// 全文件仅剩以下两处写调用：
//   1. run() 开头：store.load_checkpoint(...)             （读）
//   2. run_inner StepEnd + run() 末尾：store.checkpoint(delta)  （唯一写）
// 其余原 save_msg / update_status / save_tool_execution 调用全部移除。

// ── store.rs ──
impl ConversationContext {
    /// 唯一写入口（运行时）。旧方法 save_msg / save_tool_execution / update_status
    /// 保留给网关工具与测试使用，文档标注：不得在运行时主路径调用（coding-rule.md §10.1）。
}
```

## 调用关系

```
LoopEngine ──(唯一写)──▶ store.checkpoint(delta)
     │
     └─(唯一读)──▶ store.load_checkpoint(n)
网关工具 / 测试 ──▶ save_msg / update_status / save_tool_execution（非运行时路径）
```

## 集成验证清单

```bash
# 1. 自检红线：运行时主路径无散落写入口（应无输出）
grep -rn -E "\.save_msg\(|\.update_status\(|\.save_tool_execution\(" src/agent/loop_engine.rs

# 2. 全量测试（含运行时边界用例）
cargo test -p mas

# 3. 自检脚本（依赖红线 + 编译 + 测试 + 契约）
bash .agents/skills/mas-selfcheck/scripts/selfcheck.sh

# 4. 端到端闭环（持久化模式）
cargo run -- mas agent run --conversation-id 1 "任务A"        # 正常完成
cargo run -- mas agent run --conversation-id 2 "需要确认"     # 挂起 → 输出 Suspended
cargo run -- mas agent resume --conversation-id 2 --tool-use-id xxx --value '{"text":"好的"}'
                                                              # 恢复 → 继续执行到完成
# 5. 崩溃恢复（手工模拟）
#    运行中 Ctrl-C → 再次 run → 恢复 Budget（turns/cost_usd）与消息窗口
```

## 设计要点

1. **收口是步骤 3 的自然收敛**：步骤 3 已切主路径到 `checkpoint()`，本步只做"删除残留 + 标注公开面"，风险最低。
2. **旧方法不删除**：`save_msg` 等仍被网关工具 / 测试使用，删除会造成破坏（`coding-rule.md` §10.1 允许保留，仅禁止运行时主路径）。
3. **乐观锁（可选）**：若需要防并发写，在 `checkpoint()` 内加 `expected_message_count` 守卫（`chat_messages` 计数），冲突返回错误由调用方重读重建——**本期单进程写可不做**，此处标注为 TODO。
4. **验收标准**：自检 FAIL = 0；端到端"挂起 → 恢复 → 完成"闭环跑通；纯内存模式行为与改造前一致。
