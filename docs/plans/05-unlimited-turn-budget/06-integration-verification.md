# 步骤 6：集成验证

> 文件：全仓验证，无新增代码
> 依赖：[步骤 1](./01-config-and-defaults.md) - [步骤 5](./05-contract-sync.md)

---

## 目标

验证整个计划跑通：编译通过、测试全绿、迁移可执行、契约同步无 WARN、手工闭环行为符合 ADR-005。

---

## 核心定义

```bash
# 1. 编译 + 全量测试
cargo build --all-targets
cargo test -p mas --all-targets

# 2. 迁移执行（需本地 PostgreSQL）
cargo run -- migration
# 验证列默认值（psql）：
#   \d chat_conversations → max_turns 默认 0

# 3. 代码自检（依赖红线 + 契约自动修补 + 编译）
bash .agents/skills/mas-selfcheck/scripts/selfcheck.sh --fast

# 4. 手工闭环（REPL）
cargo run -- mas agent repl
#   new → status → 轮次: 0 / 无限制
#   budget → 已用轮次: 0 / 无限制
#   demo 多轮对话 → 超过 50 轮仍可继续（如不方便，用单测的 55 轮用例代替）
```

---

## 调用关系

```
cargo test ──▶ unit::session / unit::loop_engine（默认无限制 + 显式上限 + 成本上限）
cargo run -- migration ──▶ m20260807_000001 应用 → 列默认值 0
selfcheck ──▶ 契约同步检查（spec 与代码一致，无 WARN）
REPL 手工 ──▶ status / budget 展示「无限制」；显式 --max-turns 2 仍按原语义终止
```

---

## 设计要点

1. **验收判定**：`cargo test` 全绿 + selfcheck 无「契约同步」WARN + 迁移执行成功 + REPL 展示正确，四项全过视为本计划完成。
2. **回归关注点**：显式 `--max-turns 2` 的终止行为、成本上限终止、checkpoint 恢复的轮次统计（`checkpoint_smoke.rs`）必须保持全绿——证明「机制保留」未破坏。
3. **DB 环境缺失时的降级**：无本地 PostgreSQL 时，迁移步骤可标记为「待环境执行」，其余验证（编译 / 测试 / selfcheck / REPL 纯内存）不受影响。
4. **本计划不涉及提交推送**：验证通过后由 `mas-coding` / `mas-selfcheck` 按既有流程提交。
