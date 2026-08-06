# ADR-002：上下文管理挂点设计

> **状态**：Accepted
> **日期**：2026-08-06
> **关联决策**：ADR-001（决策存档机制，本决策为其首次实践）

---

## 背景与问题

- plan 03（agent-context-management）设计于 plan 04（agent-runtime-evolution）落地之前，其上下文管理方案（滑动窗口、冷/温记忆注入、工具输出截断）在 plan 04 落地后部分过时：
  - plan 03 假设上下文在 run 开头一次性组装完成；但 plan 04 引入的 checkpoint 持久化与工具循环意味着工具执行结果会持续改变会话上下文，一次性组装与实际运行形态不符
  - plan 03 的存储查询与 plan 04 已实现的 store 加载链路重复建设（`Session::load_from_db` 已成孤儿代码，无人调用）
  - plan 03 的写路径（散落 `save_msg`）与 coding-rule §10.1「checkpoint 唯一写入口」红线冲突
- 需要重新确定上下文管理在运行时架构中的挂点方式：使三组件（ContextBuilder / MemoryInjector / OutputTruncator）与已落地的 Hook 相位体系、checkpoint 持久化体系协同，而不是推翻重来。

## 决策

1. **三组件作为运行时挂点体系落地**：上下文管理不引入独立调度服务，三组件挂接在 HookEngine 既有相位上：
   - ContextBuilder 挂 **BeforeInference** 相位，每轮推理前按需组装上下文
   - MemoryInjector 作为 ContextBuilder 的下游注入记忆，只负责格式化查询结果，查询逻辑复用 store 层
   - OutputTruncator 挂 **StepEnd / checkpoint 组装期**，截断在持久化写入前统一处理
2. **上下文组装时机**：从「run 开头一次性组装」改为「BeforeInference 相位每轮刷新」，与 checkpoint 恢复、工具结果回流自然衔接。
3. **加载链路唯一化**：会话与消息加载统一走 store 层（distinct-turn 查询），废弃 Session 内自建加载方法。
4. **写入链路唯一化**：任何上下文产物（含截断后的工具输出落盘）只经 checkpoint 统一写入口持久化，不散落 `save_msg`。
5. **存量接口复用**：`Message.turn`（distinct-turn 会话标记）直接复用，不新建设计。
6. **配置统一接入**：上下文管理参数（窗口容量、记忆条数、截断阈值）纳入 `AgentConfig` 统一配置，随会话配置下发。

### 备选方案对比

| 备选方案 | 优点 | 缺点 | 结论 |
|---------|------|------|------|
| Hook 相位注入（BeforeInference 组装 + StepEnd 截断） | 与既有相位体系融合、每轮刷新贴合工具循环、写路径经 checkpoint 唯一化 | 组件间需显式约定执行顺序 | 采纳 |
| run 开头一次性组装（plan 03 原设计） | 实现简单 | 无法反映工具结果回流后的上下文变化，与 checkpoint 恢复流程脱节 | 放弃（过时） |
| 独立上下文服务 / 散落写入口 | 职责集中 | 与 checkpoint 唯一写入口红线冲突，加载链路重复建设 | 放弃 |

## 理由

1. plan 04 已落地的 Hook 相位（BeforeInference / AfterInference）与 checkpoint 体系是运行时事实标准，上下文管理挂接其上成本最低，不引入新的调度复杂度。
2. 工具循环是 agent 会话的核心形态，上下文必须在每轮推理前刷新才能反映最新工具结果；一次性组装无法满足。
3. 加载与写入链路唯一化避免「两套实现」并存：孤儿加载方法与 checkpoint 写入口重复是维护负担与数据一致性问题的根源。
4. `Message.turn` 已实现且语义一致（distinct-turn 会话），复用而非重建符合增量演进原则。
5. 配置统一进 `AgentConfig`，使上下文参数可随会话配置下发，与既有 `[agent]` 配置段保持一致。

## 正面后果

- 上下文管理成为运行时挂点体系的一部分，与 checkpoint 恢复、ToolGate 拦截等 plan 04 机制自然协同。
- 消除孤儿代码与重复写入口，运行时主路径写入口唯一（checkpoint），符合 coding-rule §10 红线。
- plan 03 的设计意图（滑动窗口、记忆注入、输出截断）全部保留，只重定位挂点，避免设计浪费。

## 负面后果与缓解

- 组件挂点分散在多个相位，执行顺序需显式约定，调试时上下文组装链路不如集中式直观。
  - 缓解：在 plan 03 重构中明确各相位职责与顺序（BeforeInference 内 ContextBuilder → MemoryInjector，StepEnd 内 OutputTruncator 先截断再持久化），并在 hook 文档记录。
- BeforeInference 每轮刷新带来额外组装开销。
  - 缓解：MemoryInjector 只格式化查询结果（查询本身走 store 的既有能力），截断阈值默认保守、仅在超限时落盘。

---

## 修订记录

| 日期 | 变更摘要 |
|------|---------|
| 2026-08-06 | 初次建档 |
