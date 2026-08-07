# 步骤 3：REPL 预算展示「无限制」

> 文件：`src/cli/repl.rs`
> 依赖：[步骤 1](./01-config-and-defaults.md)

---

## 目标

`status` 与 `budget` 两个诊断命令中，当 `max_turns == 0` 时展示「无限制」，避免出现「已用轮次: 3 / 0」这类误导性输出。

---

## 模块结构

```
src/cli/
└── repl.rs   ← [改] cmd_status / cmd_budget 轮次上限展示
```

---

## 核心定义

```rust
// src/cli/repl.rs

/// 轮次上限展示：0 显示「无限制」，否则显示数值
fn format_turn_limit(max: usize) -> String {
    if max == 0 { "无限制".to_string() } else { max.to_string() }
}

// cmd_status（原 472 行）
println!("轮次:        {} / {}", s.budget().turns, format_turn_limit(s.budget().max_turns));

// cmd_budget（原 503 行）
println!("已用轮次: {} / {}", b.turns, format_turn_limit(b.max_turns));
```

---

## 调用关系

```
REPL 命令 "status" ──▶ cmd_status  ──▶ s.budget().max_turns ──▶ format_turn_limit
REPL 命令 "budget" ──▶ cmd_budget  ──▶ b.max_turns          ──▶ format_turn_limit
```

---

## 设计要点

1. **只改展示不改语义**：`Budget` / `is_within()` / LoopEngine 全部不动，`format_turn_limit` 是纯展示辅助函数（模块私有，不导出）。
2. **成本上限展示保持数值**：`max_cost_usd` 保留（ADR-005），仍显示 `$5.0`；如需同样支持 0 = 无限制展示可仿照本函数，但不在本步骤范围（默认 5.0 非 0）。
3. **`budget_exhausted` 日志不改**：LoopEngine / `print_outcome` 的「预算耗尽：{turns} 轮，${cost_usd}」在默认无限制下只可能由成本或显式轮次上限触发，文案依然准确，避免无关改动。
