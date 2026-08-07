# 步骤 4：测试更新与新增

> 文件：`src/test/unit/session.rs` / `src/test/unit/loop_engine.rs`
> 依赖：[步骤 1](./01-config-and-defaults.md)、[步骤 2](./02-db-migration.md)

---

## 目标

将默认值断言更新为 0（无限制），并新增「默认无限制时循环不受 50 轮约束」的运行时用例；显式上限与成本上限行为复用既有用例证明。

---

## 模块结构

```
src/test/unit/
├── session.rs       ← [改] SessionConfig_default值合理：max_turns 50 → 0
└── loop_engine.rs   ← [改] +默认无限制运行用例（复用 make_session / mock provider）
```

---

## 核心定义

```rust
// src/test/unit/session.rs（SessionConfig_default值合理）
assert_eq!(cfg.max_turns, 0);      // 原断言 50 → 0（ADR-005 默认无限制）
assert_eq!(cfg.max_cost_usd, 5.0); // 成本上限保留，断言不变

// src/test/unit/loop_engine.rs（新增用例，参照既有 预算耗尽返回_budget_exhausted 的装配方式）
/// 默认无限制（max_turns = 0）：连续多轮工具调用不因轮次终止，
/// 直到模型输出 EndTurn 正常完成
#[tokio::test]
async fn 默认无限制时轮次不终止直到_end_turn() {
    // 1. make_session(0) 构造无限制会话
    // 2. mock provider 连续返回 ToolUse（复用既有 mock，可配置轮数，如 55 轮 > 旧默认 50）
    // 3. 最后返回 EndTurn 结束
    // 4. 断言：LoopOutcome::Completed，而非 BudgetExhausted；session.budget.turns == 55
}

/// 显式配置 max_turns > 0 时原语义仍生效（既有 预算耗尽返回_budget_exhausted 已覆盖，
/// 此处仅补一条 max_turns=3 的边界确认，可选）
#[tokio::test]
async fn 显式轮次上限仍按原语义终止() { ... }
```

---

## 调用关系

```
make_session(max_turns) ──▶ Session::new_in_memory ──▶ Budget::new(max_turns, cost)
        │
        ▼
LoopEngine::run ──▶ CAP 阶段 is_budget_exhausted()
        │
        ├── max_turns == 0 → 轮次维度恒通过（成本维度单独判断）
        └── max_turns == 3 → 第 4 轮前终止 → BudgetExhausted
```

---

## 设计要点

1. **复用什么、新增什么**：`Budget_max_turns为零表示无限制`（session.rs:84）已覆盖预算层语义，本步骤不改；`预算耗尽返回_budget_exhausted`（loop_engine.rs:257）已覆盖显式上限终止，不改。新增的是「默认无限制 → 55 轮不终止」的循环级用例，补上运行时闭环。
2. **mock provider 复用**：沿用 `loop_engine.rs` 既有 mock 装配方式（`make_session` + 可编程响应序列），不新造测试工具；若既有 mock 不支持「固定 N 轮 ToolUse 后 EndTurn」，扩展 mock 的响应队列即可，属测试内改动。
3. **断言成本上限仍保留**：`SessionConfig_default值合理` 中 `max_cost_usd == 5.0` 断言不动，体现 ADR-005「成本上限保留」；成本终止的既有用例（session.rs:75）继续有效。
4. **不改** `test/unit/config.rs` 与 `checkpoint_smoke.rs`：其中的 `max_turns: 50` / `Set(10)` 是显式值，用于验证显式配置解析与持久化路径，仍合法。
