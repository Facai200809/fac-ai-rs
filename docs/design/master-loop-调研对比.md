# 社区主流智能体 Master Loop 实现对比调研

> 本文档调研 Claude Code、OpenCode、DeerFlow、Reasonix、OpenWorker 五个社区热度较高的智能体的 master loop（主循环）实现方式，横向对比其设计取舍与优劣，并提炼对 MAS-Rust 自研 agentic runtime 的启示。
>
> 调研时间：2026-08。资料来源：各项目官方文档、GitHub 仓库、社区深度解析文章。

---

## 一、调研对象与维度

### 1.1 调研对象

| 项目 | 维护方 | 实现语言 | 定位 | 开源 |
|------|--------|----------|------|:----:|
| **Claude Code** | Anthropic | 闭源（TS 内核） | 终端 coding agent，agentic loop 事实标准 | ✗（有 Agent SDK） |
| **OpenCode** | SST / 社区 | TypeScript（Bun）+ Go（TUI） | 开源 Claude Code 对标，provider-agnostic | ✓ MIT |
| **DeerFlow** | ByteDance | Python（LangGraph）+ React | SuperAgent 编排框架，long-horizon 任务 | ✓ MIT |
| **Reasonix** | esengine 社区 | Go（单二进制） | DeepSeek-native 经济型 coding agent | ✓ MIT |
| **OpenWorker** | Andrew Ng 团队 | Python（aisuite）+ Tauri | 桌面 AI 同事，"不聊天只交活" | ✓ MIT |

> 注：五个项目代表了五种不同的 master loop 范式——**经典 tool-use 循环**、**框架驱动的流式循环**、**图编排型多智能体**、**缓存优先经济型循环**、**交付物导向审批循环**。

### 1.2 调研维度

- **循环结构**：单次迭代的状态流转
- **终止与熔断**：如何决定 loop 停止
- **工具调度**：并行 / 串行策略
- **错误处理**：工具失败后 loop 行为
- **上下文管理**：长会话的上下文压缩
- **多智能体**：是否支持 agent 间协作
- **可扩展性**：工具/能力的接入方式（MCP 等）
- **核心取舍**：每个项目最在意的优化目标

---

## 二、Claude Code：Agentic Loop 的事实标准

Claude Code 是当前 coding agent 领域的标杆，其 agentic loop 设计被广泛模仿（OpenCode、Reasonix 等均明确对标它）。

### 2.1 核心循环

```
┌─────────────────────────────────────────────────────┐
│  单次迭代                                             │
│                                                       │
│  1. SystemMessage(init) → 注入 system prompt + tools  │
│  2. LLM 推理 → 返回 AssistantMessage                  │
│     ├── 纯文本回答 → end_turn（终止）                  │
│     └── tool_use blocks → 进入步骤 3                   │
│  3. 工具执行（只读并行 / 有状态串行）                   │
│  4. tool_result 反馈进上下文 → 回到步骤 2              │
└─────────────────────────────────────────────────────┘
```

三阶段心智模型：**Plan → Act → Observe**。

### 2.2 工具调度策略（关键差异化点）

| 工具属性 | 调度方式 | 示例 |
|----------|----------|------|
| 只读工具（read-only） | **并行** batch 执行，结果合并 | Read、Glob、Grep |
| 有状态工具（stateful） | **串行**执行，逐个等待完成 | Edit、Write、Bash |

这是 Claude Code 区别于简单"串行调用所有工具"的核心设计：模型可在单次响应中输出多个 tool_use，harness 按 `read_only` 标志分组调度。

### 2.3 Hook 机制

Claude Code 提供两个拦截点：

- **PreToolUse**：工具执行前触发，可**拦截 / 修改 / 放行**。用于实现 guardrail（如禁止特定命令）、权限审批。
- **PostToolUse**：工具执行后触发，用于**审计日志**、结果后处理。

PreToolUse 拦截后，相当于向上下文注入一条"工具未执行"的反馈，agent 据此自我修正。

### 2.4 错误语义与熔断

- **`isError: true` 语义**：工具执行失败时返回 `isError: true`，loop **继续**而非中断——agent 观察错误、自我修正（如修正命令参数后重试）。只有未捕获的 panic/异常才会中断 loop。
- **轮次熔断**：`--max-turns N` 限制最大迭代次数，超限强制终止。
- **预算熔断**：累计 token 成本超阈值时终止。
- **三类停止条件**：success（任务完成）/ failure（不可恢复错误、重试上限）/ budget（轮次/成本/时间超限）。

### 2.5 小结

| 维度 | Claude Code |
|------|-------------|
| 循环结构 | reason → tool → feedback，单 agent 闭环 |
| 终止熔断 | end_turn / max-turns / budget 三重 |
| 工具调度 | 只读并行 + 有状态串行 |
| 错误处理 | `isError` 不中断，agent 自我修正 |
| 核心取舍 | **精确的行为控制**（hook、调度、熔断全可控） |

**优势**：循环语义清晰、hook 注入点完善、错误处理成熟，是生产级 coding agent 的黄金标准。

**劣势**：闭源；Agent SDK 虽可嵌入但仍绑定 Anthropic 模型与 API；多 agent 编排能力较弱（subagent 是隔离 session，非真正协作）。

---

## 三、OpenCode：开源对标 + 框架驱动

OpenCode 是 SST 团队维护的开源 coding agent，定位为 Claude Code 的 provider-agnostic 替代品，核心用 Vercel **AI SDK** 驱动。

### 3.1 架构：客户端 / 服务器分离

```
┌──────────────┐   HTTP/SSE   ┌──────────────────────────┐
│  Go TUI      │ ◄──────────► │  Bun (JS) HTTP Server     │
│  (终端交互)   │              │  (Hono + AI SDK)          │
└──────────────┘              │                           │
                              │  Session.prompt()         │
                              │  ├── system prompt 组装    │
                              │  ├── tools 注册            │
                              │  ├── streamText() 循环     │
                              │  └── process() 事件消费    │
                              └──────────────────────────┘
```

TUI 与 server 解耦，任何 HTTP 客户端（移动端、Web、脚本）都可驱动 agent。Server 通过 SSE 实时推送消息 part。

### 3.2 循环实现：AI SDK 的 streamText + multi-step

OpenCode 的 master loop 本质是 **AI SDK 的 multi-step tool usage**，而非自研状态机：

```typescript
const stream = streamText({
  maxRetries: 3,
  maxOutputTokens: outputLimit,
  abortSignal: abort.signal,
  tools: tools,                              // AI SDK 标准 tool 定义
  stopWhen: async ({ steps }) =>
    steps.length >= 1000 || processor.getShouldStop(),   // 双重终止
  messages: [...system, ...history],
})
const result = await processor.process(stream)
```

- **终止条件**：`steps.length >= 1000`（硬上限）或 `processor.getShouldStop()`（权限拒绝等软停止）。
- **process() 消费 fullStream**：逐事件处理 `tool-call` / `tool-result` / `tool-error` / `text-delta` / `start-step` / `finish-step`，并持久化到磁盘。

```
fullStream 事件流：
  start-step   → Snapshot.track()（Git 快照）
  tool-call    → 更新 part 状态为 running
  tool-result  → 更新 part 状态为 completed
  tool-error   → 若为 Permission.RejectedError 则 shouldStop=true
  text-delta   → 累积文本输出
  finish-step  → getUsage() 计算成本
```

### 3.3 关键工程细节

- **权限系统**：每个工具/agent 配置 `ask` / `allow` / `deny`，支持 glob 模式（如 `git *: ask`）。`Permission.ask()` 阻塞等待用户确认，拒绝则触发 `shouldStop`。
- **Git 快照回滚**：每个 `start-step` 用 `git write-tree` 捕获工作区状态（不改历史），出错可 `read-tree + checkout-index` 恢复。这是 tool error 后安全回退的关键。
- **上下文压缩**：当 `tokens > (context_limit - outputLimit) * 0.9` 时，自动调用 compaction agent 生成摘要，替换历史消息。
- **LSP 诊断反馈**：edit 工具执行后主动 `LSP.touchFile()` + `LSP.diagnostics()`，将编译/类型错误注入上下文，形成"改代码 → 拿诊断 → 修正"的闭环。
- **subagent（Task 工具）**：primary agent 通过 Task 工具创建**子 session**，子 session 有独立上下文窗口、独立工具集、甚至独立模型，执行完返回最终文本。
- **doom_loop 防护**：内置 `doom_loop` 权限项，检测 agent 卡死时注入 recovery prompt。

### 3.4 小结

| 维度 | OpenCode |
|------|----------|
| 循环结构 | AI SDK streamText multi-step（非自研状态机） |
| 终止熔断 | steps >= 1000 / 权限拒绝 shouldStop / 用户中断 |
| 工具调度 | AI SDK 默认并行独立 tool calls（prompt 鼓励并行读） |
| 错误处理 | tool-error 持久化；权限拒绝则停止；Git 快照回滚 |
| 核心取舍 | **开发速度与 provider 无关性**（借力 AI SDK） |

**优势**：provider-agnostic（一套代码适配 Claude/GPT/Gemini）；客户端/服务器架构优雅，可远程驱动；工程细节扎实（快照、压缩、LSP、权限）。

**劣势**：master loop 受限于 **AI SDK 的抽象边界**——hook 注入点、调度策略的精细控制需在 SDK 之上打补丁；hardcode `steps >= 1000` 缺乏预算熔断；TypeScript 运行时（Bun）性能不如编译型语言。

---

## 四、DeerFlow：Graph 编排型多智能体

DeerFlow（Deep Exploration and Efficient Research Flow）是 ByteDance 的开源 **SuperAgent harness**，定位与前三者根本不同——它不是单 agent 的 coding 工具，而是**编排多个 sub-agent 的协调层**。

### 4.1 定位：Harness 而非 Agent

> "A harness does not do the pulling — the horses do. DeerFlow does not write your code directly. It decides which sub-agents to spawn, what tools each gets, how much context they carry, and how their results merge."

DeerFlow 的 "master loop" 不是单 agent 的 tool-use 循环，而是**有状态图（Stateful Graph）的节点流转**。

### 4.2 架构：基于 LangGraph 的有状态图

```
┌──────────────────────────────────────────────────────────┐
│                  LangGraph Stateful Graph                  │
│                                                            │
│   ┌────────────┐    ┌────────────┐    ┌──────────────┐    │
│   │ Coordinator│───▶│  Planner   │───▶│ Research Team│    │
│   │ (lead agent│    │ (任务拆解)  │    │ (fan-out)    │    │
│   │  路由决策)  │    └─────┬──────┘    └──────┬───────┘    │
│   └────────────┘          │                  │            │
│         ▲                 │ checkpoint       │ fan-in     │
│         │                 ▼                  ▼            │
│   ┌─────┴──────┐    ┌───────────┐    ┌──────────────┐    │
│   │  Reporter   │◀───│ Human     │◀───│ Synthesis    │    │
│   │ (报告生成)   │    │ Review    │    │ (结果聚合)    │    │
│   └────────────┘    └───────────┘    └──────────────┘    │
│                                                            │
│   每个 node = 独立计算单元，通过结构化消息共享 context       │
│   Checkpoint 支持任意节点暂停/恢复（Human-in-the-Loop）     │
└──────────────────────────────────────────────────────────┘
```

核心节点角色：

| 节点 | 职责 |
|------|------|
| **Coordinator（Lead Agent）** | 接收请求、路由决策、维护高层计划、调整编排 |
| **Planner** | 将任务拆解为子任务，决定 spawn 哪些 sub-agent |
| **Research Team** | fan-out 出多个 sub-agent 并行执行（研究/编码/生成） |
| **Synthesis** | fan-in 聚合 sub-agent 结构化结果 |
| **Reporter** | 生成最终交付物（报告/代码/幻灯片） |

### 4.3 核心模式：Fan-out → Fan-in

```
用户请求
   │
   ▼
Coordinator 评估 ──▶ Planner 拆解 ──▶ fan-out
                                        │
                    ┌───────────────────┼───────────────────┐
                    ▼                   ▼                   ▼
              sub-agent A        sub-agent B         sub-agent C
              (研究维度1)         (写代码)             (生成图)
              [独立沙箱]          [独立沙箱]           [独立沙箱]
              [隔离上下文]        [隔离上下文]         [隔离上下文]
                    │                   │                   │
                    └───────────────────┼───────────────────┘
                                        ▼
                                    fan-in
                                        │
                                        ▼
                              Synthesis 聚合 → Reporter 输出
```

**关键设计**：

- **上下文隔离**：每个 sub-agent 只接收它需要的上下文片段，而非完整历史。研究电池技术的 agent 不需要知道排版 agent 的偏好。
- **并行执行**：独立子任务并行；有依赖时由 Coordinator 串行编排。
- **沙箱隔离**：Local / Docker / Kubernetes 三级执行模式，每个任务独立文件系统（`/mnt/user-data/`），子进程崩溃不波及宿主。

### 4.4 Checkpoint 与 Human-in-the-Loop

LangGraph 的 checkpoint 机制允许任务在**任意节点暂停并恢复**：

- Planner 产出计划后可暂停，等待人类审批修订后再继续（Human-in-the-Loop plan revision）。
- 结合可视化调试（LangSmith / Langfuse tracing），多 agent 状态追踪远比黑盒 loop 透明。

### 4.5 小结

| 维度 | DeerFlow |
|------|----------|
| 循环结构 | LangGraph 有状态图，节点流转（非 tool-use 循环） |
| 终止熔断 | 图执行完成 / 节点失败 / Human 审批拒绝 |
| 工具调度 | sub-agent 级并行（fan-out），node 内各自调度 |
| 错误处理 | 沙箱隔离单 agent 崩溃；checkpoint 回退 |
| 核心取舍 | **多 agent 编排能力**（牺牲轻量与简单） |

**优势**：原生多智能体编排；checkpoint 使 long-horizon 任务可暂停/恢复；上下文隔离避免窗口爆炸；沙箱安全。

**劣势**：**重量级**——全栈（LangGraph server + Gateway API + React 前端 + Nginx + Docker）资源占用大；复杂度高（config/skill/MCP/sandbox 多表面）；模型成本放大（N 个 sub-agent = N 倍 LLM 调用）；**不适合单 codebase 深度重构**（它自述 Claude Code 仍更适合此类任务）。

---

## 五、Reasonix：Cache-First 经济型 Loop

Reasonix（DeepSeek-Reasonix）是社区构建的 DeepSeek-native 终端 coding agent。它的核心创新不在能力广度，而在**将 prefix-cache 稳定性作为整个 loop 的不变量**，把长会话成本压到极低。

### 5.1 设计哲学：Cache Discipline

> "Cache stability is not a feature you turn on; it is an invariant the entire loop is designed around."

真实数据：单日处理 4.35 亿输入 token，**99.82% cache 命中率**，成本从约 $61 降至 $12。DeepSeek 的 prefix-cache 命中计费约为 miss 的 10%，因此保持前缀字节级稳定 = 极致省钱。

### 5.2 三大支柱

Reasonix 围绕三大支柱设计：

#### 支柱 1：Cache-First Loop（缓存优先循环）

上下文划分为三个区域，确保前缀字节稳定：

```
┌─────────────────────────────────────────────────────────┐
│  上下文三区域                                             │
│                                                           │
│  ┌─────────────────┐  immutable（不可变前缀）              │
│  │ system prompt    │  - 会话开始时计算一次，hash 后 pin    │
│  │ tool specs       │  - 后续请求字节级不变 → 100% 命中     │
│  │ few-shot 示例    │                                     │
│  └─────────────────┘                                     │
│  ┌─────────────────┐  append-only（只追加日志）            │
│  │ assistant turns  │  - 单调增长，永不重写历史             │
│  │ tool results     │  - 保证前缀匹配前一次请求             │
│  └─────────────────┘                                     │
│  ┌─────────────────┐  volatile（易失暂存区）               │
│  │ R1 推理 thoughts │  - 持有推理内容与瞬态 plan            │
│  │ 瞬态状态          │  - fold 进 log 前先 distill 蒸馏     │
│  └─────────────────┘                                     │
└─────────────────────────────────────────────────────────┘
```

**关键**：append-only 日志永不重写历史条目，保证每次请求的前缀与上一次完全匹配 → 触发 DeepSeek 自动前缀缓存。volatile 区域的 R1 推理内容在折叠进日志前先蒸馏，避免污染前缀。

#### 支柱 2：Tool-Call Repair（工具调用修复）

针对 DeepSeek 模型的经验性失败模式，设计**四遍修复管线**：

| 修复遍 | 解决问题 | 机制 |
|--------|----------|------|
| **flatten** | 深层 schema 参数丢失 | 检测 >10 叶子参数或深度 >2 的 schema，转为 dot-notation 展示给模型 |
| **scavenge** | 模型把 tool call 写进 reasoning block 忘记发出 | 正则 + JSON parser 扫描 `reasoning_content` 恢复 |
| **truncation** | 输出截断导致 JSON 不平衡 | 检测不平衡括号，补全闭合或请求续写 |
| **storm** | 重复调用相同工具+参数 | 滑动窗口内抑制相同 `(tool, args)` 元组，注入反思轮 |

这是 Reasonix 最独特的贡献——**通用框架看不到这些 DeepSeek 特有的失败模式**，因为它们是为不同缓存机制设计的。

#### 支柱 3：Cost Control（成本控制）

```
默认: v4-flash + max effort (1x 成本，单轮 < $0.05)
         │
         ├── 检测到挣扎信号（SEARCH 未找到 / 修复管线激活）
         │     └── 自动升级 v4-pro（3 次挣扎/轮 后，1-3x）
         │
         └── 用户手动 /pro 命令 → 下一轮强制 v4-pro (~12x)
```

- **turn-end 自动压缩**：工具结果超 3000 token 自动裁剪
- **flash-first 默认**：绝大多数轮次用便宜模型
- **失败信号自动升级**：检测到困难时透明切换强模型

### 5.3 工具调度与架构

- **并行分发**：parallel-safe 工具（`read_file`、`web_search`）分组经 `Promise.allSettled` 并发（默认 chunk=3，硬上限 16）；mutating 工具（`write_file`）串行。
- **config-driven**：provider、agent、tools、plugins 全部在 `reasonix.toml` 声明，无硬编码模型。
- **plugin-driven**：外部工具作为子进程经 stdio JSON-RPC（MCP-compatible）接入；内置工具编译期自注册。
- **双模型可选**：executor + planner 可在不同 cache-stable session 并行。

### 5.4 小结

| 维度 | Reasonix |
|------|----------|
| 循环结构 | CacheFirstLoop（三区域上下文 + append-only 保证） |
| 终止熔断 | max_rounds / 任务完成 |
| 工具调度 | parallel-safe 并发（Promise.allSettled）+ mutating 串行 |
| 错误处理 | 四遍 tool-call 修复（模型输出层面自愈） |
| 核心取舍 | **经济性（prefix-cache 命中率）优先于通用性** |

**优势**：长会话成本极低（99.82% 命中率）；tool-call 修复管线解决真实痛点；单 Go 二进制零依赖分发。

**劣势**：**DeepSeek-only**，强耦合单一后端（这是 feature 而非 bug，但限制了适用范围）；上下文三区域管理增加复杂度；工具修复针对 DeepSeek 特性，迁移到其他模型价值有限。

---

## 六、OpenWorker：交付物导向 + 审批门控

OpenWorker 是吴恩达（Andrew Ng）团队于 2026 年 7 月开源的桌面 AI 同事（MIT 协议）。它的核心差异化定位是"**不聊天，只交活**"（delivers finished work, not just chat）——产出的是完成的交付物（文档、表格、报告），而非对话回合。

### 6.1 架构：基于 aisuite 的桌面 Agent

```
┌────────────────────────────────────────────────┐
│              OpenWorker desktop app            │  Tauri 壳 + React GUI
├────────────────────────────────────────────────┤
│           local agent server (Python)          │  engine · tools · connectors
│             built on aisuite                   │  (Runner.run 多轮循环)
├───────────────┬────────────────┬───────────────┤
│  your files   │   your tools   │  your model   │  一切在本机运行
│  & terminal   │ 25+ connectors │  any provider │  自带 API key
└───────────────┴────────────────┴───────────────┘
```

OpenWorker 的 engine 构建在 **aisuite** 之上——一个轻量级 Python 库，提供跨 provider 的统一 Chat Completions API 和带工具/toolkits/MCP 的 Agents API 层。aisuite 是 OpenWorker 的母框架（OpenWorker 最初在 aisuite 仓库内开发）。

### 6.2 循环实现：aisuite Runner + max_turns

OpenWorker 的 master loop 本质是 **aisuite Agents API 的 Runner.run()** 多轮循环：

```python
# aisuite 的 Agent 声明 + Runner 执行
agent = Agent(
    name="worker",
    model="anthropic:claude-sonnet-4-6",       # 模型无关，随时切换
    instructions="...",                          # system prompt
    tools=[*ai.toolkits.files(root="."),
           *ai.toolkits.git(root="."),
           *ai.toolkits.shell(root=".")],       # 预置沙箱化工具族
)
result = Runner.run(agent, "prepare a customer brief")
# Runner 内部：发送 → 工具调用 → 结果回传 → 重复，直到完成或 max_turns
```

aisuite 提供两种循环模式：

| 模式 | 机制 | 适用 |
|------|------|------|
| **max_turns 自动循环** | 设 `max_turns=N`，aisuite 自动执行 tool calls、回传结果、重复，直到对话完成或轮次耗尽 | 生产 harness（OpenWorker 用此模式） |
| **手动循环** | 不设 max_turns，传 OpenAI 格式 JSON tool spec，aisuite 返回 tool-call 请求，调用方自行运行 loop | 需要完全控制循环逻辑时 |

### 6.3 关键设计：交付物导向与审批门控

OpenWorker 在标准 tool-use 循环之上叠加了两个核心设计：

#### 交付物导向（Deliverable-Oriented）

```
传统 agent:  用户提问 → 对话回合 → 文本回答 → (用户手动操作)
OpenWorker:  用户说成果 → 任务拆解步骤 → 跨应用执行 → 产出文件交付物
                                                      (文档/表格/报告/网页)
```

工作流四步：
1. **告诉成果**：用户说想要的结果（"准备客户简报"、"理清我的日历"）
2. **任务拆解**：OpenWorker 把任务拆为步骤，跨桌面/文件/连接应用工作
3. **审批门控**：有后果的操作（发消息、改日历、跑命令）前先 check-in
4. **交付成品**：用户得到完成的交付物，而非 to-do list

#### 审批门控（Approval-Gated）

| 操作类型 | 门控行为 |
|----------|----------|
| 读操作（文件读取、查询） | 自动执行 |
| **写/发送/shell 命令** | **审批门控**——用户 approve 或 redirect |
| 无人值守（scheduled）运行 | 审批请求停在 inbox，不自行行动 |

审批策略由 aisuite 的 **Tool policies** 实现：`RequireApprovalPolicy`、allow/deny lists、或自定义 callable 决定哪些 tool call 需要审批。

### 6.4 生产级特性

aisuite Agents API 为生产 harness 提供的关键能力：

| 能力 | 说明 |
|------|------|
| **Tool policies** | `RequireApprovalPolicy` / allow-deny lists / 自定义 callable 控制工具执行 |
| **State stores** | 持久化和恢复运行（in-memory / file / Postgres），跨进程继续对话 |
| **Artifacts & tracing** | 捕获 agent 产出物和每一步执行轨迹 |
| **Toolkits** | 预置沙箱化工具族（files / git / shell），开箱即用 |
| **MCP 原生** | 任何 MCP server 的工具可直接传给模型，无需样板代码 |

OpenWorker 在此基础上扩展了：
- **25+ 连接器**：GitHub、Slack、Jira、Notion、Linear、HubSpot、Outlook、Gmail、Google Calendar 等
- **调度自动化**：定期运行（晨报、周报、频道监控），运行结果含完整 transcript
- **Slack 触发**：@OpenWorker 在频道触发桌面 session，结果回传为 thread reply
- **本地优先隐私**：agent loop、对话、token、key 全在本地，数据只在选择的模型和集成时离开本机

### 6.5 小结

| 维度 | OpenWorker |
|------|------------|
| 循环结构 | aisuite Runner.run max_turns 多轮循环 |
| 终止熔断 | max_turns / 任务完成 |
| 工具调度 | aisuite 默认（toolkits 分族） |
| 错误处理 | aisuite 标准 tool-error 回传 |
| 核心取舍 | **交付物产出 + 审批安全**（优先于循环精细控制） |

**优势**：交付物导向的 UX 差异化（产出文件而非对话）；审批门控使无人值守运行安全可行；模型完全无关（bring your own key，含 Ollama 本地）；25+ 连接器覆盖真实办公场景；state stores 支持跨进程恢复。

**劣势**：master loop 受限于 **aisuite 抽象边界**——hook 注入点、调度策略不如自研精细；Python 后端性能不如编译型语言；桌面应用定位（Tauri 壳），不适合 headless 服务端嵌入；循环本身无创新（标准 tool-use），差异化全在 UX 层和连接器生态。

---

## 七、横向对比矩阵

### 7.1 Master Loop 机制对比

| 维度 | Claude Code | OpenCode | DeerFlow | Reasonix | OpenWorker |
|------|:-----------:|:--------:|:--------:|:--------:|:----------:|
| **循环范式** | tool-use 循环 | 框架流式循环 | 图节点流转 | 缓存优先循环 | 交付物导向循环 |
| **是否自研状态机** | ✓（闭源） | ✗（AI SDK） | ✓（LangGraph） | ✓（CacheFirstLoop） | ✗（aisuite） |
| **单/多 agent** | 单（subagent 隔离） | 单（Task 子 session） | **多（原生编排）** | 单（subagent 隔离） | 单 |
| **并行工具调度** | ✓ 只读并行 | ✓ AI SDK 默认 | sub-agent 级并行 | ✓ Promise.allSettled | △ aisuite 默认 |
| **Pre/Post Hook** | ✓ 完善 | △ 插件系统 | ✓ 节点拦截 | △ 审查门 | ✓ tool policies |
| **错误自愈** | `isError` 不中断 | tool-error 持久化 | 沙箱隔离 | **四遍修复管线** | △ 标准 tool-error |
| **轮次熔断** | ✓ max-turns | ✓ steps≥1000 | 图完成 | ✓ max_rounds | ✓ max_turns |
| **预算熔断** | ✓ 成本阈值 | △ usage 统计 | ✗ | ✓ flash/pro 分级 | ✗ |
| **上下文压缩** | ✓ 自动 | ✓ 90% 阈值摘要 | ✓ 隔离+offload | ✓ turn-end 3000tok | △ state store 恢复 |
| **Human-in-the-Loop** | △ 权限审批 | ✓ ask 权限 | **✓ checkpoint 暂停** | ✓ 审查门 | **✓ 审批门控+inbox** |

### 7.2 工程特性对比

| 维度 | Claude Code | OpenCode | DeerFlow | Reasonix | OpenWorker |
|------|:-----------:|:--------:|:--------:|:--------:|:----------:|
| **语言/运行时** | TS（闭源） | TS(Bun)+Go | Python+React | Go（单二进制） | Python+Tauri(React) |
| **Provider 锁定** | Anthropic | 无（AI SDK） | 无（LangChain） | **DeepSeek** | 无（aisuite） |
| **MCP 支持** | ✓ client | ✓ client | ✓ client+server | ✓ bridge | ✓ client |
| **沙箱隔离** | △ 权限 | ✗ 快照回滚 | **✓ Docker/K8s** | △ allowlist | △ 审批门控 |
| **可远程驱动** | SDK | **✓ HTTP/SSE** | ✓ Web/IM 频道 | △ ACP | ✓ Slack/调度触发 |
| **可观测性** | △ | ✓ SSE 事件 | **✓ tracing 链路** | ✓ 成本面板 | ✓ artifacts+tracing |
| **连接器生态** | △ 文件/shell | △ 文件/shell | ✓ 搜索+IM | △ 文件/shell | **✓ 25+ SaaS 连接器** |
| **核心优化目标** | 行为精确控制 | 开发速度/通用 | 编排能力 | **经济性** | **交付物+安全** |
| **复杂度** | 中 | 中 | **高** | 中 | 中 |
| **轻量程度** | 中 | 中 | **重** | 轻 | 中 |

### 7.3 五种范式一句话总结

| 范式 | 代表 | 一句话 |
|------|------|--------|
| 经典 tool-use 循环 | Claude Code | "reason → tool → feedback，hook + 调度 + 熔断全可控" |
| 框架驱动流式循环 | OpenCode | "借力 AI SDK，provider 无关，工程细节扎实" |
| 图编排多智能体 | DeerFlow | "fan-out/fan-in + checkpoint，为 long-horizon 编排而生" |
| 缓存优先经济循环 | Reasonix | "prefix-cache 是不变量，四遍修复治模型病，长会话最省钱" |
| 交付物导向审批循环 | OpenWorker | "aisuite 驱动，不聊天只交活，审批门控让无人值守安全" |

---

## 八、对 MAS-Rust Master Loop 的启示

MAS-Rust 的定位是**多智能体拼台**（platform），master loop 是平台心脏。基于以上调研，提炼关键设计启示。

### 8.1 应当复刻的（来自 Claude Code）

这些是生产级 agentic loop 的必备项，MAS-Rust 方案 B 已规划，需确保落地：

1. **只读并行 / 有状态串行的调度策略**——`Tool::read_only()` 标志驱动分组调度。
2. **PreToolUse / PostToolUse hook**——guardrail 与审计的注入点。
3. **`isError: true` 错误语义**——工具失败让 agent 自我修正，不中断 loop。
4. **预算/轮次双熔断**——`--max-turns` + 成本阈值。

### 8.2 值得借鉴的工程细节（来自 OpenCode）

OpenCode 的工程打磨值得参考：

1. **Git 快照回滚**：每个 step 前用 `git write-tree` 捕获状态，tool error 后可回退。MAS-Rust 的沙箱层应内置此机制。
2. **LSP 诊断反馈闭环**：edit 后主动拉诊断注入上下文。这是 grounding agent、防止跑偏的有效手段。
3. **doom_loop 检测**：检测 agent 卡死后注入 recovery prompt，而非任其空转烧钱。
4. **权限系统的 glob 粒度**：`git *: ask` / `npm test: allow` 的细粒度控制。

> **但需警惕 OpenCode 的教训**：master loop 完全依赖 AI SDK 抽象，导致 hook/调度的精细控制受限于 SDK 边界，且 `steps >= 1000` 缺乏真正的预算熔断。MAS-Rust 坚持自研状态机（方案 B）是正确选择。

### 8.3 多智能体编排的参考（来自 DeerFlow）

DeerFlow 的编排思想对 MAS-Rust Phase 6（多 Agent 编排）有直接参考价值：

1. **Fan-out → Fan-in 模式**：primary agent 通过 delegation tool fan-out 子任务，结果 fan-in 聚合。
2. **上下文隔离**：子 agent 只接收所需上下文片段，而非完整历史——避免上下文窗口爆炸。
3. **Checkpoint 暂停/恢复**：long-horizon 任务可在关键节点暂停等待 Human 审批。
4. **沙箱三级隔离**：Local / Docker / K8s，按安全需求分级。

> **DeerFlow 的反例**：全栈重量级，资源占用大，模型成本放大 N 倍。MAS-Rust 应保持单 binary 的轻量，多 agent 编排作为可选层而非默认形态。

### 8.4 经济性设计的前瞻（来自 Reasonix）

Reasonix 的 cache-first 思想值得提前纳入 MAS-Rust 的设计考量：

1. **append-only 上下文日志**：历史条目永不重写，保证前缀稳定。这与"上下文压缩时重写历史"存在张力——MAS-Rust 可采用"压缩结果作为新前缀，旧历史归档"的折中。
2. **工具调用修复**：针对目标模型的失败模式设计修复管线。MAS-Rust 若主打 DeepSeek/国产模型，这是差异化能力；若主打 Claude/GPT，则 `isError` 自愈已足够。
3. **成本分级（flash/pro）**：默认便宜模型，检测困难自动升级。MAS-Rust 的 provider 层应支持 per-turn 模型切换。
4. **turn-end 自动压缩**：工具结果超阈值裁剪，防止单条结果撑爆上下文。

### 8.5 交付物导向与审批安全的启示（来自 OpenWorker）

OpenWorker 的设计为 MAS-Rust 的产品化方向提供了重要参考：

1. **交付物导向的 UX**：agent 的产出应是可分享的文件/成果，而非纯对话回合。MAS-Rust 的 session 设计应考虑产出物持久化（artifacts）。
2. **审批门控策略**：写/发送/shell 操作强制审批，无人值守运行把审批停到 inbox。MAS-Rust 的 hook 引擎应内置 `RequireApprovalPolicy` 语义，PreToolUse hook 即审批拦截点。
3. **State stores 跨进程恢复**：in-memory / file / Postgres 三级 state store 支持会话跨进程恢复。MAS-Rust 的 SessionManager 应支持持久化与 resume。
4. **连接器生态**：25+ SaaS 连接器是 OpenWorker 的核心壁垒。MAS-Rust 通过 MCP + A2A 可获得类似的生态扩展能力。

> **OpenWorker 的定位反思**：它的循环本身无创新（标准 aisuite tool-use），差异化全在 UX 层和连接器。这印证了一个规律——**master loop 是基础设施，差异化在上层**。MAS-Rust 自研 loop 是做基础设施，上层 UX 和生态才是产品壁垒。

### 8.6 MAS-Rust Master Loop 推荐设计（综合五家之长）

```
┌──────────────────────────────────────────────────────────────┐
│                MAS-Rust Master Loop Engine                     │
│                                                                │
│  ┌────────────┐   ┌───────────────┐   ┌──────────────────┐    │
│  │ Session     │   │ Agentic Loop  │   │  Policy / Hook   │    │
│  │ Manager     │──▶│ State Machine │──▶│  Engine          │    │
│  │             │   │               │   │                  │    │
│  │ ·上下文     │   │ init          │   │ ·PreToolUse ✓CC  │    │
│  │ ·append-only│  │  → reason     │   │ ·PostToolUse ✓CC │    │
│  │  log ✓RX    │   │  → repair ✓RX │   │ ·Guardrail ✓OC   │    │
│  │ ·预算/轮次  │   │  → dispatch   │   │ ·doom_loop ✓OC   │    │
│  │ ·快照 ✓OC   │   │  → feedback   │   │ ·Budget/Turn ✓CC │    │
│  └────────────┘   │  → terminate  │   │ ·Cost tier ✓RX   │    │
│                    └───────────────┘   └──────────────────┘    │
│                                                                │
│  调度: 只读并行 ✓CC | 有状态串行 ✓CC | tool result 压缩 ✓RX     │
│  错误: isError 自愈 ✓CC | tool repair ✓RX | 快照回滚 ✓OC        │
│  多agent: fan-out/fan-in ✓DF | 上下文隔离 ✓DF | checkpoint ✓DF  │
│  安全/交付: 审批门控 ✓OW | artifacts ✓OW | state resume ✓OW     │
│                                                                │
│  (✓CC=借鉴Claude Code ✓OC=借鉴OpenCode ✓DF=借鉴DeerFlow        │
│   ✓RX=借鉴Reasonix ✓OW=借鉴OpenWorker)                         │
└──────────────────────────────────────────────────────────────┘
```

**综合取舍**：以 Claude Code 的循环语义为骨架（精确可控），吸收 OpenCode 的工程细节（快照/权限/doom_loop/LSP），预留 DeerFlow 的多 agent 编排能力（fan-out/fan-in/checkpoint），借鉴 Reasonix 的经济性设计（append-only/cost-tier/tool-repair），参考 OpenWorker 的交付物导向与审批安全（审批门控/artifacts/state-resume）。这正是方案 B"自研 Agentic Runtime"的价值所在——只有自研核心，才能无摩擦地融合五家之长。

---

## 附录：参考资料

| 项目 | 资料 |
|------|------|
| Claude Code | 官方 Agent SDK 文档；Anthropic tool use 文档；社区 internals 分析 |
| OpenCode | [opencode.ai/docs](https://opencode.ai/docs/agents/)；[How Coding Agents Actually Work: Inside OpenCode](https://cefboud.com/posts/coding-agents-internals-opencode-deepdive/) |
| DeerFlow | [github.com/bytedance/deer-flow](https://github.com/bytedance/deer-flow)；社区架构解析（termdock / linkstartai） |
| Reasonix | [github.com/esengine/DeepSeek-Reasonix](https://github.com/esengine/deepseek-reasonix)；pyshine 架构分析；Developers Digest cache-first 评论 |
| OpenWorker | [github.com/andrewyng/openworker](https://github.com/andrewyng/openworker)；[github.com/andrewyng/aisuite](https://github.com/andrewyng/aisuite)（母框架）；MarkTechPress 发布报道 |
