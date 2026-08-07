# 步骤 5：行为契约同步（spec/）

> 文件：`spec/migration-contract.md` / `spec/agent-contract.md` / `spec/database-contract.md` / `spec/api-contract.md`
> 依赖：[步骤 2](./02-db-migration.md)（迁移命名确定）

---

## 目标

按 ADR-005 同步四处行为契约中的默认值描述。均为确定性变更（默认值 50 → 0），按 `mas-contract` 方法论「最新决策直接更新」执行，无需询问。

---

## 模块结构

```
spec/
├── migration-contract.md   ← [改] 迁移清单 +m20260807_000001 及说明章节
├── agent-contract.md       ← [改] §CLI 参数 / §配置 的 max-turns 默认值
├── database-contract.md    ← [改] chat_conversations.max_turns 列默认值说明
└── api-contract.md         ← [改] 预算字段默认值语义说明
```

---

## 核心定义（各文件变更点）

```markdown
# spec/migration-contract.md §4 迁移清单追加一行：
| m20260807_000001 | `m20260807_000001_unlimited_turns_default.rs` | 增量：`chat_conversations.max_turns` 列默认值 50 → 0（ADR-005 默认无限制） |

# 并在 §4 末尾追加说明小节（与既有「增量迁移（m20260806_000001 / 000002）」并列）：
### 增量迁移（m20260807_000001）
- `ALTER TABLE chat_conversations ALTER COLUMN max_turns SET DEFAULT 0`
- 依据 ADR-005：轮次预算默认无限制；仅改列默认值，存量行数据不变。

# spec/agent-contract.md §CLI 参数表（4 列：参数/类型/默认值/说明）：
| `--max-turns` | `usize` | `0` | 最大轮次（0 = 无限制，覆盖配置） |

# spec/agent-contract.md §配置表（3 列：配置项/类型/说明，无默认值列——在说明列追加语义）：
| `max-turns` | usize | 全局默认最大轮次（默认 0 = 无限制） |

# spec/database-contract.md §表清单（chat_conversations 行）：
| `chat_conversations` | 多租户 | ... | `max_turns`（默认 0 = 无限制）... |

# spec/api-contract.md §预算字段说明：
> `max_turns` / `max_cost_usd`（预算上限，均支持 0 = 无限制；`max_turns` 默认 0、`max_cost_usd` 默认 5.0）...
```

---

## 调用关系

```
ADR-005（决策）──▶ 本步骤确定性更新 ──▶ spec/*.md
        │                                   │
        │                                   ├──▶ selfcheck §12 自动检测通过（无 WARN）
        └──▶ （若 selfcheck 对确定性项自动修补，以修补结果为准）
```

---

## 设计要点

1. **确定性 vs 非确定性**：默认值 50 → 0 是 ADR 明确、无歧义的变更，直接更新（`coding-rule.md` §12.2「有明确依据 → 直接更新」）；不需要询问用户。
2. **契约只描述语义不写实现**：spec 中只写「默认 0 = 无限制」，不写 `modify_column` 等 DDL 细节（实现归步骤 2 计划与代码）。
3. **status / budget_exhausted 描述不动**：`budget_exhausted` 状态在显式轮次上限或成本上限下仍存在（agent-contract.md §5 熔断条件表已含「0 = 无限制」条件），无需改写。
4. **执行方式**：本步骤可在 coding 阶段由 `mas-contract` 技能统一落笔，或随实现同步修改；最终以 selfcheck 的契约同步检查（§12.4）通过为准。
