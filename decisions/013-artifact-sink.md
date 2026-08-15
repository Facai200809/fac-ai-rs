# ADR-013：ArtifactSink 产物流拦截器

> **状态**：Deprecated（废弃）
> **日期**：2026-08-09
> **取代**：无
> **被取代**：`Deprecated by 028-artifact-file-transmission`（2026-08-16）
> **关联决策**：ADR-007（AG-UI wire 格式）、ADR-012（AG-UI 协议合规红线）、ADR-028（本决策被其取代）

---

## 背景与问题

- 项目通过工具调用（如 `write_artifact_file`）输出产物文件（HTML 攻略、数据报告等），但当前流式管道只有标准 AG-UI 事件（`TOOL_CALL_*`），前端无法区分"这是产物"还是"这是普通工具调用"，也无法获得产物的结构化元信息。
- 需要一种机制：在不改变主流式管道的前提下，旁路监听工具调用流，按用户配置的 DSL 规则匹配并转译为自定义产物事件，经 AG-UI `RAW` 事件送达前端。
- 关键约束：主流不能被旁路阻塞——标准 `TOOL_CALL_*` 事件必须实时输出，产物事件延迟到达可接受。

## 决策

- **ArtifactSink 作为装饰器包装 RedisStreamSink**：主流原样透传（先走），旁路通过 mpsc channel 异步处理（后走），两者真并发互不阻塞。产物事件匹配成功后回注给 inner sink（RedisStreamSink），redis 发布出口仍只有一个。
- **DSL 驱动**：匹配规则由前端用户填表 → gateway 接口 → 存库 → agent 启动时按 tenant_id 加载一次，实例化 ArtifactSink。规则不热更新。
- **保守匹配策略**：ToolStart 时按 `tool_name` 入跟踪列表（pending），ToolDelta 积累到阈值（20 次）才尝试 JSON 增量解析，解析成功且 args 匹配才进入 active 状态产出事件；不匹配则移出跟踪。
- **独立 artifact_id**：匹配成功后分配独立 UUID 作为产物事件标识，不复用 tool_call_id，前端可区分两套事件流。
- **wire 层走 AG-UI RAW 事件**：`AgentStreamEvent` 新增 `Custom` 变体，经 `on_event` 翻译为 `AguiEvent::Raw { event, source: "artifact" }`；source 固定写死 `"artifact"`（本链路专用，不做自定义）。
- **end 事件解压完整 args**：ToolEnd 时把完整 args 全部字段解压进 RAW 的 event 对象（`row = { event: {..., type, filename, content }, source: "artifact" }`）。
- **规则为空不装配**：tenant 无规则时 RedisStreamSink 直接使用，零开销。

### 备选方案对比

| 备选方案 | 优点 | 缺点 | 结论 |
|---------|------|------|------|
| A. 装饰器 + mpsc channel 旁路（本决策） | 主流不阻塞、单 redis 出口、sequence 统一、FIFO 保证 | 单旁路场景下 channel 略重 | **采纳** |
| B. FanOut 管线零件（多 sink 扇出） | 扩展第二个旁路时清晰 | 需 FanOut 基建 + 多 sink 状态协调；当前只有一个旁路过重 | 放弃（未来出现第二旁路时再演进） |
| C. 串行 emit（emit 内直接处理） | 实现最简 | 旁路阻塞主流，provider 消费流变慢 | 放弃 |
| D. Provider 直接产产物事件 | 无中间层 | provider 耦合产物业务策略 + AG-UI 协议格式 | 放弃 |

## 理由

1. **真并发不阻塞主流**：emit 只多一个 `sender.send()`（纳秒级非阻塞），旁路的积累解析、JSON 提取、状态机全在独立 tokio task 里跑。provider 消费 genai 流的速度不受产物拦截影响。
2. **mpsc channel 保证顺序**：单消费者串行 `recv()`，FIFO 保证产物事件 start → content → end 顺序不乱。直接 `tokio::spawn` 每次处理则无法保证顺序。
3. **装饰器而非 FanOut**：当前只有一个旁路且共享 redis 出口，装饰器最简洁。ArtifactSink 没有自己的 redis pool / sequence / runId——这些全由 inner（RedisStreamSink）统一管理，避免事件序列号分裂。未来出现第二个独立旁路时再演进为 FanOut。
4. **DSL 驱动实现用户自定义**：前端用户通过 JSON 规则配置匹配条件（tool_name + args）和输出格式（event_prefix + stream_field），无需改代码即可支持新的产物类型。
5. **RAW 事件是 AG-UI 原生扩展位**：`RAW { event, source }` 天然用于透传非标准事件，source 固定 `"artifact"` 标识链路来源，完全符合 AG-UI 协议规范（ADR-012 红线）。

## 正面后果

- 前端可区分标准工具调用流和产物流，按 `RAW { source: "artifact" }` 路由到专用产物渲染组件。
- 用户通过前端配置即可新增产物类型，无需改 Rust 代码。
- 主流零阻塞，产物事件延迟到达不影响 agent 核心推理速度。
- 规则为空时零开销（不装配 ArtifactSink）。

## 负面后果与缓解

- 产物事件必然晚于对应的标准 ToolCall 事件到达前端（旁路积累解析延迟）。
  - 缓解：这是预期行为；前端标准 ToolCall 流做基础渲染，artifact RAW 事件延迟到达时增强展示。
- mpsc channel 的消费者 task 生命周期管理。
  - 缓解：sender 存在于 ArtifactSink（随 LoopEngine 生命周期），sender drop 时 receiver.recv() 返回 None，task 自然退出。
- JSON 增量解析的复杂度。
  - 缓解：手写针对性状态机（约 100-150 行），只处理"提取已知字段名对应的值"，精确可控。
- DSL 规则表达能力有限（JSON 结构化匹配，非任意表达式）。
  - 缓解：覆盖核心场景（tool_name + args 字段匹配）；复杂匹配逻辑后续按需扩展 DSL 语法。

---

## 修订记录

| 日期 | 变更摘要 |
|------|---------|
| 2026-08-09 | 初次建档：ArtifactSink 装饰器 + mpsc channel 旁路 + DSL 驱动，产物事件经 RAW 透传 |
| 2026-08-16 | **废弃**：三段式 RAW 产物事件机制与 ArtifactSink 旁路被 ADR-028 取代（产物改走 media 路径 + 单发事件）。代码与 `agent_artifact_rules` 表**保留不删**，agent 启动时不再装配 ArtifactSink 装饰器，省旁路开销；本 ADR 状态改为 Deprecated |
