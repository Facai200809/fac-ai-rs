# MAS-Rust Master Loop vs Tirea Master Loop：对比与重构分析

> 本文是对《[tirea-全面调研.md](./tirea-全面调研.md)》的配套分析。对比对象：
> - **MAS-Rust**：当前项目 `src/agent/` 自研 master loop（下文简称"我方 loop"）
> - **Tirea（Awaken）**：crates.io `tirea` 0.5.0 生态 + 当前主分支 awaken 0.6（下文简称"Tirea loop"）
>
> 分析维度：循环结构、相位粒度、工具调度、错误处理、终止熔断、上下文管理、持久化/checkpoint、HITL、插件/扩展、多 agent、协议、可观测性。
> 结论先行：**论 master loop 本身的细节与完备度，Tirea 全面胜出；但"谁更适合 MAS-Rust"是另一个问题**——见第六、七章。

---

## 一、双方 Master Loop 形态速览

### 1.1 我方 loop（src/agent/loop_engine.rs，约 390 行）

```
INIT（注入 system prompt + tools + 上下文）
  → REASON（LlmProvider::chat_stream 流式推理）
  → 终止判断（EndTurn → Completed / ToolUse → 继续 / 其他 → Completed）
  → CAP（预算检查：turns + cost_usd 双熔断）
  → DISPATCH（read_only 并行 batch + 有状态串行）
      ├─ PreToolUse hook（Allow / Deny / Modify）
      ├─ Tool::call → ToolResult（失败 is_error=true，agent 自我修正）
      └─ PostToolUse hook（审计）
  → FEEDBACK（tool_result 注入 history，落盘）
  → 终止工具检查（finish / ask_user 触发后直接结束）
  ↺ 回到 REASON
```

结构：**经典 Claude Code 式 tool-use 状态机**，单函数内 while loop + 显式分支，无状态机框架。

### 1.2 Tirea loop（九相位 + 四机制，0.5/0.6）

```
RunStart → [StepStart → BeforeInference → [推理] → AfterInference
            → ToolGate（逐 call 裁决：block/suspend/set-result/allow）
            → BeforeToolExecute → [执行] → AfterToolExecute
            → StepEnd（checkpoint 落盘 + stop conditions 评估）] × N → RunEnd
```

结构：**相位驱动的插件执行引擎**。每个 phase 内 GATHER（并行 hooks + 快照隔离 + MergeStrategy 合并 + Exclusive 自动回退）/ EXECUTE（action convergence loop，≤16 轮）。控制流完全状态机化：`RunLifecycle`（Running↔Waiting→Done）+ `ToolCallStates`（每工具独立生命周期），`RunStatus` 是全部 tool call 状态的投影。

---

## 二、逐维度对比

| 维度 | 我方 loop | Tirea loop | 差距评估 |
|---|---|---|---|
| **循环范式** | tool-use 状态机（单 while loop） | 相位引擎（9 phases × GATHER/EXECUTE） | Tirea 结构化更强 |
| **Hook/拦截点** | 2 个：PreToolUse / PostToolUse（Allow/Deny/Modify） | 9 个 phase + ToolGate 三级裁决（Block>Suspend>SetResult）+ BeforeToolExecute/AfterToolExecute | **Tirea 粒度细一个数量级**；我方缺推理前/后拦截（无法动态改 tools/model/终止） |
| **工具调度** | 只读并行 + 有状态串行（`Tool::read_only()`） | SequentialToolExecutor（默认）/ ParallelToolExecutor 可插拔 | 相当（我方已达行业标准）；Tirea 可配置 |
| **错误处理** | `isError` 不中断，agent 自我修正；未知工具返回 error | 同款语义 + `ConsecutiveErrors` 停止条件 + ToolCallStates 独立失败态 | 相当，Tirea 多"连续失败熔断" |
| **终止熔断** | 轮次 + 成本（USD）双熔断；finish/ask_user 终止工具 | 7 种声明式 Stop Conditions（MaxRounds/Timeout/TokenBudget/ConsecutiveErrors/StopOnTool/ContentMatch/LoopDetection） | 我方成本口径（$）更直接；Tirea 覆盖面与可配置性更强 |
| **死循环检测** | DoomLoopHook（PreToolUse 窗口检测） | LoopDetection 停止条件（StepEnd 评估） | 相当（我方实现借鉴 OpenCode，Tirea 是 Claude 同款） |
| **上下文管理** | 滑动窗口（按 turn 裁剪，丢消息）+ 工具输出截断（50KB 设计）+ 冷/温记忆注入（mem_cold/mem_warm，设计已定部分实现） | ContextPlugin（逻辑压缩 + 硬截断 + prompt caching）+ append-only compaction（`CompactionMark` 不丢原始消息）+ effective_policy 阈值夹紧 | **Tirea 不丢数据、可压缩恢复；我方滑窗是"有损裁剪"**。不过我方冷/温记忆体系（confidence 打分、过期）是 Tirea 没有的 |
| **持久化/checkpoint** | 逐条消息落盘（save_msg）+ 工具审计 + 会话状态 update；**无事务、无 run 快照、崩溃后只能重建 history 不能恢复执行态** | **事务性 checkpoint**：ThreadCommit（message delta + 乐观锁 + RunRecord 投影）单事务提交；StepEnd 每轮落盘；崩溃/挂起后从上一完整 step 恢复；append-only 防覆盖 | **Tirea 碾压**——checkpointer 是其核心卖点，我方完全没有 |
| **HITL / 挂起** | `ask_user` 是普通工具：返回文本 → loop 直接 Completed。**无法中途暂停等待外部决策** | 一等公民：ToolGate Suspend → RunStatus::Waiting → wait_for_resume_or_cancel → 部分恢复 + 三种 resume 模式 + SSE 断线重连 | **Tirea 碾压**——这是生产级 agent 平台必备能力 |
| **取消** | 无 CancellationToken（进程级中断即终止） | 协作式取消（phase 边界/推理前/工具中三处检查） | Tirea 胜 |
| **插件/扩展** | 编译期注册：Tool + Hook（无配置化） | **plugin-first**：5 注册表 + AgentSpec 纯数据定义 + `Plugin::register()` 统一注册（tools/hooks/state/actions/effects/permission） | **Tirea 碾压**——我方改一个工具集/策略要改代码重编译 |
| **多 agent / handoff** | 规划中：Orchestrator 持有多个 LoopEngine 实例（内核零改动） | 原生：Handoff = step 边界 re-resolve（ActiveAgentKey 变化 → 换 config/model/tools）；A2A backend 可指向远端 agent | Tirea 原生支持，我方仍是空头计划 |
| **协议适配** | 自定义 Redis pub/sub 流式事件（AgentStreamEvent），无标准协议 | AI SDK v6 / AG-UI / A2A / MCP / ACP / A2UI 全套适配器 + SSE 重连重放 | **Tirea 碾压**（我方 02-streaming-output 计划里也没有协议层） |
| **可观测性** | tracing 日志 + 工具执行审计表（agent_tool_executions） | OTel trace/metrics + trace 持久化归因 + 审计日志 + eval 框架 | Tirea 胜 |
| **runtime 编排** | `LoopEngine::run(&mut Session)`，调用方持有状态；无活跃 run 注册表 | `AgentRuntime`/`AgentOs` + ActiveRunRegistry（每 thread 单 run）+ RunHandle（cancel/send_decision）+ Mailbox（持久队列/租约/分布式） | **Tirea 碾压**——我方无 run 生命周期管理 |
| **代码规模/复杂度** | agent 模块约 3-4k 行，loop 核心 390 行，易读易改 | 多 crate 系统 + 42 篇 ADR；四机制/相位/convergence 语义学习曲线陡 | **我方胜**（简单是真实优势） |

---

## 三、谁更强？细节谁做得更好？

### 3.1 结论：单论 master loop 的完备度与细节，Tirea 明显更强

理由（按重要性排序）：

1. **可恢复性（checkpoint）**：我方 loop 是"无状态执行器 + 逐条消息落盘"，进程崩溃后对话历史还在，但**执行现场（已执行的 step、挂起的工具、RunLifecycle）全部丢失**。Tirea 把"每轮 StepEnd 事务性 checkpoint + append-only + 乐观锁"做成运行时不变量——这是从"demo loop"到"生产 agent 平台"的分水岭。
2. **HITL 挂起/恢复**：没有 Waiting 状态，就没有审批、没有工具中途要用户输入、没有跨 SSE 连接的恢复。我方 `ask_user` 是一次性"问完就完"，无法"等用户回话再继续同一 run"。这是当前 loop 与"通用任务智能体平台"定位之间最大的能力缺口。
3. **相位粒度**：9 phase vs 2 hook。`BeforeInference`（改 tools/model/skip）、`AfterInference`（改 tool calls/请求终止）、`ToolGate`（纯裁决，与执行副作用分离）这些点位上，我方要加任何能力都得改 loop 核心代码；Tirea 是加一个 PhaseHook 插件。
4. **插件与配置化**：AgentSpec 纯数据 + 5 注册表 + resolve()，意味着 agent 可以从配置/DB/网络生成，可在线调整 prompt/model/tools/permission 而不重编译——我方 `MASTER_SYSTEM_PROMPT` 还是常量字符串。
5. **协议生态**：我方连前端都是自研 Redis pub/sub 事件格式；Tirea 直接输出 AI SDK/AG-UI 标准协议，前端生态即插即用。

### 3.2 我方 loop 在哪里更好

1. **简单性与可审计性**：390 行核心循环，任何工程师 30 分钟能读完看懂。Tirea 的 GATHER/EXECUTE + 四机制 + convergence loop，理解成本高一个量级，排错（尤其并行 hook 合并、action 收敛）难度大。
2. **成本口径**：我方按 `cost_usd`（内置价格表）熔断，直接对应账单；Tirea 的 TokenBudget 是 token 数，不是钱。
3. **多租户/沙箱配套**：我方 Session 内置 `tenant_id / user_id` 与 per-conversation workspace 隔离、memory 工具按实体 scope——这些是平台层能力，Tirea 没有对等物（它面向通用场景，多租户/沙箱由调用方自建）。
4. **记忆设计**：冷/温记忆（confidence 排序、过期过滤、system prompt 注入）是 MAS-Rust 的自有设计；Tirea 明确不做 LLM-managed memory。

### 3.3 一句话总结

> **Tirea 赢在"运行时的工程完备度"（checkpoint/HITL/相位/插件/协议），我方赢在"内核的简洁性与平台自有能力"（成本熔断/多租户沙箱/冷温记忆）。但简洁不应该是缺失生产级能力的理由——我方 loop 目前的真实定位是"可用的 v0.1 内核"，而非"生产级平台心脏"。**

---

## 四、当前项目 agent 模块盘点（重构基线）

以 `src/agent/` 为准（未统计 shared/gateway/worker）：

| 模块 | 文件 | 规模（估） | 要点 |
|---|---|---|---|
| tool | `tool/{trait,registry,mod}.rs` + `tool/builtin/{script,control,data,http,memory,search}.rs` | ~1.2k 行 | `Tool` trait（name/description/schema/read_only/is_terminal/call）；builtin 含 Deno 脚本、read/write data、http、memory、search |
| hook | `hook/{trait,mod}.rs` + `audit.rs` + `doom_loop.rs` | ~300 行 | PreToolUse/PostToolUse；AuditHook；DoomLoopHook（窗口重复检测） |
| provider | `provider/{core,extra,demo,trait,stream_sink}.rs` | ~700 行 | `LlmProvider` trait（chat/chat_stream）；GenaiProvider 包装 genai 0.6；成本价格表；流式事件翻译 |
| session | `session.rs` | ~420 行 | Session/Budget/workspace 隔离/load_from_db 滑窗/enforce_window |
| store | `store.rs` | ~170 行 | ConversationContext：save_msg/save_tool_execution/save_memory/update_status/update_title |
| loop_engine | `loop_engine.rs` | ~390 行 | 见 1.1 |
| mod.rs | `mod.rs` | ~170 行 | 入口 + MASTER_SYSTEM_PROMPT 常量 |

合计 **约 3.3k 行核心**。配套：DB 表（chat_messages / chat_conversations / agent_tool_executions / mem_hot / mem_warm / mem_cold）、Redis pub/sub 流式、sea-orm 持久化、genai provider。

**技术栈对照**：双方都用 genai（我方 `genai 0.6`，Tirea 的 `GenaiExecutor` 同为 genai 系）——Provider 层迁移成本较低；其余（sea-orm vs awaken-stores、自研 Redis 事件 vs AgentEvent+协议编码、Session vs RunActivation）全部需要改写。

---

## 五、用 Tirea（Awaken）重构 agent 模块：优劣势与成本

### 5.1 优势（能得到什么）

1. **立即获得生产级能力**：事务性 checkpoint/恢复、HITL 挂起/恢复、SSE 重连、协作式取消、Mailbox 持久队列——这些是我方"规划中"或"没有"的能力，自研每个都是 1-2 周的工程量，且很难一次做到 Tirea 的边界严谨度（42 篇 ADR 打磨过）。
2. **协议生态一步到位**：AI SDK v6 / AG-UI / CopilotKit / A2A / MCP / ACP 适配器现成——直接命中我方 `方案决策.md` 里"MCP 远程工具 + A2A 远程 agent + Skill 扩展生态"的规划。
3. **配置化 agent**：AgentSpec + 5 注册表 + Admin Console 的 tune-first 工作流，prompt/model/tools/permission 在线调整，与平台"多智能体拼台"定位天然契合。
4. **插件机制**：MCP/skills/permission/observability/generative-ui 都是现成 plugin，挂上即用；我方要做的 MCP 客户端、skill 目录、权限策略全部免开发。
5. **与 genai 同源**：Provider 层模型（GenaiExecutor ↔ GenaiProvider）概念对齐，推理层心智负担小。

### 5.2 劣势与风险（要付出什么）

1. **依赖风险（最大顾虑）**：极早期项目——tirea 名下载量 265、0 star/0 fork、单作者、pre-1.0；0.5→0.6 是 breaking 大改（契约拆 split、RunRequest→RunActivation、checkpoint 词汇改名），且项目经历过 carve→tirea→awaken 三次改名。**把平台心脏押在一个随时可能大改的早期依赖上，风险极高**。
2. **复杂度跃迁**：四机制（State/Action/Effect/StateMachine）+ GATHER/EXECUTE + 9 phase + convergence 语义，团队学习与排错成本陡增；"简单可审计"的 390 行核心优势消失。
3. **数据模型/平台能力回退**：
   - 我方多租户（tenant_id/user_id）与 per-conversation workspace 沙箱、Deno 脚本运行时、成本(USD)熔断、冷/温记忆——Tirea 没有对等物，需要在它的插件体系上重建；
   - Tirea README 明确"不提供内建 file/shell/web 工具"——我方 7 个 builtin 工具要全部在 awaken 的 Tool 接口上重写（Tool trait 概念相近，迁移工作量中等）。
4. **存储/持久化改造**：我方 sea-orm + Postgres + Redis；awaken 用自有 store 契约（PgCommitCoordinator 可用，但表结构与事务边界要对齐其契约），Redis 事件流要替换为 AgentEvent + 协议编码——**现有 DB schema、gateway 接口、前端流式协议全部要动**。
5. **版本漂移**：awaken 主分支 API 与 crates.io 发布版不同步（README 说 0.5→0.6 需迁移指南），用 git 依赖还是 crates.io 版本本身是个决策。

### 5.3 迁移映射表（改造工作量直观化）

| 我方组件 | 迁移到 | 工作量 | 说明 |
|---|---|---|---|
| `Tool` trait + builtin ×7 | awaken `Tool` + ToolDescriptor | 中（每工具 1-2 天） | 接口相近；sandbox/workspace 上下文要接 ToolCallContext |
| `LlmProvider`/GenaiProvider | GenaiExecutor / ProviderRegistry | 低 | 同为 genai 系 |
| `Hook`（Pre/Post） | PhaseHook（9 phase）或 ToolGateHook | 中 | 模型不同：按 phase 注册，AuditHook→AfterToolExecute，DoomLoopHook→LoopDetection |
| `Session`/Budget/workspace | RunActivation + State keys + AgentSpec | 高 | 身份/沙箱要封装进激活上下文与插件 |
| `ConversationContext` 持久化 | CommitCoordinator + stores（Pg） | 高 | 表结构与事务边界对齐其契约 |
| 自研 Redis 流式事件 | AgentEvent + AiSdkEncoder/AgUiEncoder + SSE | 高 | 前端协议要跟着换 |
| gateway 会话/消息/记忆接口 | awaken-server 路由或自接 runtime | 高 | 我方 API 契约（spec/api-contract）需重映射 |
| 冷/温记忆体系 | 自研 plugin（reminder/prompt_segments 之上） | 中 | Tirea 无对等物 |
| 成本 USD 熔断 | 自研 stop condition / AfterInference hook | 低 | TokenBudget 之外补一个 |
| 多租户隔离 | 自研（resolve 时 scope） | 中 | awaken 面向通用场景，无内置租户 |

### 5.4 成本估算（相对，非人日精确值）

- **方案 A：全量迁到 awaken server 模式**——最大，涉及 gateway/DB/前端协议全链路改造，且承担依赖风险。**不推荐**。
- **方案 B：以 runtime library 模式嵌入**——保留我方 gateway/DB/前端，把 `src/agent/` 替换为 awaken runtime 调用（工具重写 + 持久化适配 + 流式事件转接）。中等偏大成本，能力收益明显，但被 pre-1.0 依赖锁死。
- **方案 C：不替换，借鉴**（详见第六章）——成本最低、风险为零。

---

## 六、建议：不重构，而是"移植思想"（方案 C）

核心判断：**我方 loop 的结构（Claude Code 式 tool-use 状态机）是正确的，缺的是 Tirea 那套"生产化边界"，而非循环本身。** 而 Tirea 的价值不在于被 import，而在于它的 ADR 把每个生产问题（checkpoint 原子性、拦截与执行分离、挂起恢复、写入口唯一性）都给出了可照搬的设计。建议按优先级移植：

| 优先级 | 移植项 | 移植自 | 我方落地形态 |
|---|---|---|---|
| P0 | **事务性 checkpoint**：run 快照 + 消息 + 状态单事务提交；StepEnd 落盘；崩溃恢复 | ADR-0012/0036/0038 | `ConversationContext` 增加 `checkpoint()`（事务内写 messages + run_snapshot）；新增 run_snapshots 表；`load_from_db` 升级为从 checkpoint 恢复 |
| P0 | **HITL 挂起**：ToolCallStates（Suspended/Resuming）+ Waiting run 状态 + 决策通道 | ADR-0001/0006/0011 | `ask_user`/审批工具改为 Suspend 语义；Session 增加 Waiting 状态与 decision 队列；gateway 加 resume 接口 |
| P1 | **相位扩展**：BeforeInference/AfterInference 注入点（改 tools/model/终止） | ADR-0006 | `LlmProvider` 调用前后各加一个 hook 点（向后兼容默认空实现） |
| P1 | **拦截与执行分离**：Block/Suspend/SetResult 三级裁决 | ADR-0016 | 在 PreToolUse 之上引入 ToolGate 决策优先级 |
| P1 | **写入口收口**：所有持久化走唯一入口（类比 CommitCoordinator） | ADR-0038 | 移除散落的 save_msg/update_status 直调 |
| P2 | **插件化 agent 定义**：AgentSpec 纯数据 + registry/resolve | ADR-0010 | 把 AgentConfig 序列化；tools/provider 按 id 注册 |
| P2 | **协议层**：先接 AI SDK/AG-UI（复用我方 Redis 事件做 SSE 转发） | 官方适配器 | 需要时再引，不必现在就上 |
| 不移植 | 四机制/相位引擎本体、mailbox 队列、OTel/eval | — | 复杂度不值得；我方按需自建轻量版 |

**理由**：P0 两项（checkpoint + HITL）直接决定"生产级"与否，且是当前缺口最痛处；P1 是低成本高收益的注入点扩展；P2 是平台化方向，但可等架构稳定后逐步做。保持单 binary、自研内核（方案决策.md 的核心立场）不变——这正是那篇调研得出的"master loop 是基础设施，自研才有上层差异化"的结论。

---

## 七、决策建议汇总

| 选项 | 收益 | 成本/风险 | 建议 |
|---|---|---|---|
| A. 全量迁 awaken server | 协议/checkpoint/HITL 全送 | 全链路改造 + 极早期依赖 + 版本漂移 | ✗ 不推荐 |
| B. 嵌入 awaken runtime | 能力收益大 | 中偏大 + 被 pre-1.0 锁死 | △ 观察期可再评估（待其 ≥1.0 / 社区起量） |
| **C. 移植思想（推荐）** | 以最低成本拿到 80% 价值 | 自研工作量，但风险可控 | ✓ **立即执行 P0** |

> 一句话：**Tirea 是当前最值得抄作业的 Rust agent 运行时设计蓝本，但还不是值得赌上平台心脏的依赖。** 先移植它的边界（checkpoint 事务、HITL、相位注入、写入口收口），把我们的 loop 从"v0.1 内核"升级为"生产级内核"；待 awaken 成熟（≥1.0、有社区）后再评估是否整体换底。
