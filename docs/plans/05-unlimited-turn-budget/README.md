# 05 取消轮次预算限制（默认无限制）实现计划

> 依据 [ADR-005：取消轮次预算限制（默认无限制）](../../../decisions/005-cancel-turn-budget-limit.md)。
> 约束来源（实现前必须先读）：
> - `.agents/rules/coding-rule.md` §6（配置三处同步）、§11（决策存档红线）、§12（行为契约同步）
> - [ARCHITECTURE.md](../../../ARCHITECTURE.md)（模块边界与依赖方向）
> - `spec/agent-contract.md` / `spec/database-contract.md` / `spec/migration-contract.md`（行为契约，本计划步骤 5 同步更新）

---

## 目标

将轮次上限 `max_turns` 的产品默认值从 50 改为 0（无限制），循环终止条件收敛为 EndTurn / 挂起 / 错误 / 成本上限；字段与机制全部保留，显式配置 `max_turns > 0` 时仍按原语义生效。

验证命令：

```bash
cargo test -p mas -- unit::session:: --nocapture
cargo test -p mas -- unit::loop_engine:: --nocapture
cargo run -- migration
bash .agents/skills/mas-selfcheck/scripts/selfcheck.sh --fast
```

---

## 架构总览（涉及文件）

> 本计划只改默认值 / 展示 / 迁移 / 测试 / 契约，不新增任何类型与模块，无新造轮子。

```
src/
├── agent/
│   ├── session.rs                    ← [改] SessionConfig::default() max_turns 50 → 0
│   ├── loop_engine.rs                ← [不改] 终止逻辑已支持 0 = 无限制（is_within）
│   └── context/builder.rs            ← [不改] 窗口裁剪已用 max_context_window，与预算解耦
├── cli/
│   ├── agent.rs                      ← [改] --max-turns 默认 "50" → "0"
│   └── repl.rs                       ← [改] status / budget 展示"无限制"
├── shared/config/
│   ├── config.example.toml           ← [改] max-turns = 50 → 0（含注释）
│   └── loader.rs                     ← [改] max_turns 字段注释（0 = 无限制）
├── migration/
│   ├── m20260807_000001_unlimited_turns_default.rs  ← [新] max_turns 列默认值 50 → 0
│   └── mod.rs                        ← [改] 登记新迁移
└── test/
    ├── unit/session.rs               ← [改] 默认值断言 50 → 0
    └── unit/loop_engine.rs           ← [改] +默认无限制运行用例
README.md                             ← [改] 配置示例 max-turns = 50 → 0
spec/
├── migration-contract.md             ← [改] +m20260807_000001 清单与说明
├── agent-contract.md                 ← [改] --max-turns / max-turns 默认值 50 → 0
├── database-contract.md              ← [改] max_turns 列默认值说明
└── api-contract.md                   ← [改] 预算字段默认值语义说明
```

---

## 步骤索引

| 步骤 | 文档 | 内容 | 依赖 | 优先级 |
|:----:|------|------|:----:|:----:|
| 1 | [01-config-and-defaults.md](./01-config-and-defaults.md) | 配置与默认值：config.example.toml / CLI / SessionConfig::default() / loader 注释 / README 示例 50 → 0 | 无 | **P0** |
| 2 | [02-db-migration.md](./02-db-migration.md) | 新迁移：`chat_conversations.max_turns` 列默认值 50 → 0 + 注册 | 无 | **P0** |
| 3 | [03-budget-display.md](./03-budget-display.md) | REPL status / budget 展示：max_turns == 0 显示「无限制」 | 步骤 1 | P1 |
| 4 | [04-tests.md](./04-tests.md) | 测试更新：默认值断言 + 默认无限制运行用例（显式上限 / 成本上限复用既有用例） | 步骤 1、2 | **P0** |
| 5 | [05-contract-sync.md](./05-contract-sync.md) | 契约同步：migration-contract / agent-contract / database-contract / api-contract | 步骤 2 | **P0** |
| 6 | [06-integration-verification.md](./06-integration-verification.md) | 集成验证：编译 + 全量测试 + 迁移执行 + selfcheck + 手工闭环 | 步骤 1-5 | **P0** |

---

## 依赖关系

```
步骤1 配置与默认值 ─┐
                   ├──▶ 步骤3 预算展示
步骤2 DB 迁移 ─────┤        │
                   │        ├──▶ 步骤4 测试 ──▶ 步骤6 集成验证 ◀── 步骤5 契约同步
                   └──▶ 步骤5 契约同步 ──────────┘
```

步骤 1 与步骤 2 相互独立可并行；步骤 3 依赖 1；步骤 4 依赖 1、2；步骤 5 依赖 2（迁移命名）；步骤 6 是汇聚点。

---

## 约定

- 依赖方向：`agent → shared`（`ARCHITECTURE.md` 红线）；本计划无新增跨层依赖
- 配置三处同步（`coding-rule.md` §6）：`config.example.toml` ↔ `loader.rs` 结构体 ↔ `validate()`——本次仅改默认值，loader 结构体与 validate 无需变更
- 迁移：命名 `m{YYYYMMDD}_{6位序号}_{描述}.rs`，`Migrator::migrations()` 末尾追加（`migration-contract.md`）
- 测试：归口 `src/test/unit/`，断言默认值语义必须覆盖（`test-rule.md`）
- 契约：步骤 5 的 spec 更新为 ADR-005 的确定性更新（默认值 50 → 0），按 `mas-contract` 方法论直接更新，无需询问
- 注释中文；公开函数 `///` 文档注释；模块 `//!` 职责说明
- 兼容性：显式 `max_turns > 0` 行为完全不变；`Budget::is_within()` / LoopEngine CAP 逻辑零改动
