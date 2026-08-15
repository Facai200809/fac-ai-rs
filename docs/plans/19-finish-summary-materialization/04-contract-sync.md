# 步骤 4：行为契约同步

> 文件：`spec/agent-contract.md`
> 依赖：[步骤 1](./01-finish-path-checkpoint-materialize.md)、[步骤 2](./02-text-message-events.md)（行为语义已定）
> 执行方式：经 `/facai-contract` 技能（冲突检查 + 按最新 ADR-027 语义直接更新 + 验证闭环）

---

## 目标

让 `spec/agent-contract.md` 反映 finish 终止路径的新行为：`Completed { text }` 恒有 assistant text 消息承载、终止工具块补 StepEnd checkpoint、summary 物化 + TEXT_MESSAGE 事件、空 summary 跳过物化。属「有行为变化且有明确依据（ADR-027）」→ 直接更新，无需询问。

---

## 待同步内容

### 1. `spec/agent-contract.md` §1「循环结果（LoopOutcome）」映射表

在「终止工具（`finish`）触发」行（当前 L57）附近补充物化语义，并新增不变式说明：

```markdown
| `Completed { text }` | 终止工具（`finish`）触发 | `"completed"` |

> **finish 物化不变式（ADR-027）**：`LoopOutcome::Completed { text }` 的最终文本
> **MUST** 恒有一条 assistant text 消息承载——EndTurn 路径该消息天然存在；
> finish 路径 **MUST** 将 `summary` 物化为独立 assistant text 消息（与 finish 轮同坐标同事务）。
> `summary` 为空串时 **MUST** 跳过物化（不产生空消息），事件侧同样不发。
```

### 2. `spec/agent-contract.md` §3「终止工具行为」（当前 L549~L554）

将第 2 条 MUST 展开为「落库 + 物化 + 事件」三约束：

```markdown
- LoopEngine 在 DISPATCH 后检测到终止工具调用（`finish`）**MUST** 提取结果内容退出循环，返回 `LoopOutcome::Completed`。
- 终止工具触发后、退出循环前 **MUST** 执行一次 StepEnd checkpoint（唯一写入口不变）：
  finish 轮 assistant（reasoning + tool_use）与 tool_result 全量落库，**MUST NOT** 丢弃。
- 非空 `summary` **MUST** 物化为一条独立 assistant text 消息（与 finish 轮同坐标、同事务），
  并以 `TEXT_MESSAGE_START → CONTENT → END` 三段式事件发布（独立 messageId，零新事件类型）。
- 空 `summary` **MUST** 跳过物化与事件发布，但 finish 轮消息仍 **MUST** 落库。
```

### 3. §9 工具清单 `finish` 行（当前 L545）行为描述

```markdown
| `finish` | control | ✗ | ✓ | 终止循环；summary 物化为独立 assistant text 消息并走 TEXT_MESSAGE 三段式事件 |
```

### 4. `spec/api-contract.md` 检查（预期无变更）

finish 物化**不新增/不修改 HTTP 端点**、不改变消息 wire 字段（复用既有 `MessageRecord` / `ContentBlock::Text`），
经 `/facai-contract` 检查后标注「无行为变化，无需更新」即可。

---

## 调用关系

```
ADR-027（决策 1/2/3/4）
   │  语义依据
   ▼
facai-contract 技能
   ├─ 冲突检查：§1 / §3 / §9 现状 vs ADR-027 → 有行为变化、有明确依据
   ├─ 直接更新：agent-contract.md（上述 3 处）
   ├─ 检查 api-contract.md → 无变更
   └─ 验证：selfcheck 契约同步项通过（无确定性缺失 WARN）
```

---

## 设计要点

1. **直接更新而非询问**：ADR-027 状态 Accepted、语义明确（决策 1~5 + 备选方案结论），属 `coding-rule.md` §12.2「有行为变化且有明确依据 → 直接更新」，无需再问用户。

2. **契约只写「MUST 行为」不写实现**：`agent-contract.md` 记录的是行为契约，不落 `OutputTruncator` / `materialize_finish_summary` 等实现细节（实现归 `docs/plans/`，契约只记「物化 + 三段式事件 + 空跳过」的 MUST 语义）。

3. **`api-contract.md` 预期零改动**：物化消息经既有 `chat_messages` 表与 `MessageRecord` DTO 回放，无新端点/新字段——这是「复用优先」的正面体现，契约同步只需确认无需更新。

4. **finish 工具 description 同步（关联项）**：ADR-027 负面后果第 3 条要求「契约同步时更新 finish 工具描述」。`FinishTool::description()`（`src/agent/tool/builtin/control.rs`）现为「提供最终输出摘要，调用后 loop 终止」，需微调为体现「summary 将物化为最终回复」——此项属代码改动，建议在步骤 5 提交前随契约一并落实（一行文案）。

5. **自检命令锚点**：同步后运行 `bash .agents/skills/facai-selfcheck/scripts/selfcheck.sh --fast` 确认契约项无「非确定性缺失 WARN」；若 selfcheck 仍报确定性缺失（如新术语未登记），交由 facai-contract 幂等修补。
