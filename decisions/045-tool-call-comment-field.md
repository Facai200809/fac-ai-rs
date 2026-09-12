# ADR-045：工具调用 comment 字段

> **状态**：Accepted
> **日期**：2026-09-12
> **取代**：（无）
> **被取代**：（无）
> **关联决策**：ADR-009（MCP 扩展层）、ADR-031（Agent 资源资产模型）

---

## 背景与问题

- Agent 运行时通过 `ToolSpec.schema` 将工具参数 schema 注入 LLM，LLM 生成调用参数后由
  `Tool::call` 执行。当前工具调用参数只承载"做什么"（具体字段），**不承载"为什么调用"**。
- 在对工具调用做审计、hook 裁决、结果归因时，缺少 AI 侧的调用意图说明，无法快速判断
  "这次调用是为了完成什么具体操作"，排障与可解释性成本高。
- 需为工具调用增加一个统一的 `comment` 字段，让 AI 在每次调用时用自然语言说明意图。
  但并非所有工具都需要——意图已自解释的工具加该字段属冗余 token。

### 适用范围（用户已确认）

除以下三个工具外，**其他全部工具**均增加 `comment` 字段：

- `finish`：`summary` 已表达最终输出，意图自解释。
- `ask_user`：`question` 已是明确提问，意图自解释。
- `activate_skill`：激活是显式动作，`name`（技能名）即意图。

MCP 工具（`mcp__{server}__{tool}`）属于"其他"，同样增加 `comment`，但按下节「MCP 特殊处理」透传规则执行。

## 决策

为所有工具（内置 / 技能 / MCP）的调用参数 schema 增加一个**可选**（不加入 `required[]`）的
**`comment`** 字符串字段，用于 AI 说明本次调用该工具的意图 / 原因（为什么需要调用，
或为了完成什么具体操作）。下列工具豁免：`finish`、`ask_user`、`activate_skill`。

- **schema 注入**：集中处理，注入点唯一——`ToolRegistry::tool_specs()` 构造 `ToolSpec` 时
  向 `schema.properties` 注入 `comment`。若某工具 schema 已自带同名 `comment` 属性则**保留原语义**，不覆盖。
- **内置/技能工具**：`call` 只按名取参，天然忽略多余字段，无需逐个改动执行逻辑。
- **MCP 特殊处理**（`McpTool`）：

| 场景 | 行为 |
|------|------|
| 远端 schema **无** `comment` 属性 | LLM 侧 schema 仍声明 `comment`（平台注入），但 `call` 转发到远端**前剥离**该字段（不透传） |
| 远端 schema **有**同名 `comment` 属性 | 视为远端真参数，`call` 按原样**透传**，不剥离 |
| 提示词语义说明 | 跟随远端：LLM 看到的 MCP 工具 description 保持 `[MCP: {server}] {remote.description}`，**不追加**平台 comment 说明文案；comment 仅通过 schema 声明存在 |

### 备选方案对比

| 备选方案 | 优点 | 缺点 | 结论 |
|---------|------|------|------|
| 方案 A：集中注入（`tool_specs` 统一加 comment + `McpTool` 转发前剥离） | 单一改动点覆盖全部工具，MCP 透传判定集中在适配器，维护成本低、不易遗漏 | 需为内置/技能工具豁免逻辑与 MCP 剥离逻辑各建一处判定 | **采纳** |
| 方案 B：逐工具在各自 `schema()` 手写 comment 字段 | 每个 schema 显式可见 | 需改 16+ 处工具定义，MCP 动态工具仍须单独处理，易漏、diff 大 | 放弃 |
| 方案 C：给所有工具（含 `finish`/`ask_user`/`activate_skill`）无差别加 comment | 逻辑最简 | 三个自解释工具被强塞意图说明，浪费 token、噪音大 | 放弃 |

## 理由

1. **单一注入点**全覆盖内置 + 技能 + MCP 三类工具，避免逐工具改 schema 的高维护成本与遗漏风险
   （`tool_specs()` 是注入 LLM 的唯一入口，多个消费方共享）。
2. **内置/技能工具零逻辑改动**：`call` 按名取参天然忽略多余字段，comment 只是参数里的一个可选属性。
3. **MCP 透传判定基于远端 schema 是否定义同名 `comment`**：天然区分"平台注入的元数据"与"远端需要的真参数"，
   同名则说明远端确有此参数，交还远端；不同名则剥离，避免把平台字段误传给不认识它的 server。
4. **提示词语义跟随远端**：MCP 工具的语义来源是 server description，平台不注入额外 comment 说明文案，
   不篡改/叠加远端语义，与"资源即云，平台不越权"的一贯原则一致。
5. **豁免三个自解释工具**（用户确认）：`finish`/`ask_user`/`activate_skill` 的既有字段已表达意图，
   加 comment 属冗余，减少无效 token。comment 为**可选**，兼容所有工具的生成稳定性。

## 正面后果

- 每次工具调用附带 AI 意图说明，审计、hook 裁决、结果归因可读性与可解释性显著提升。
- 实现集中、侵入面小：只新增注入点与 MCP 拦截逻辑，内置/技能执行逻辑零改动。
- MCP 高度兼容：不透传平台字段给远端，远端既有 `comment` 参数语义不受影响。

## 负面后果与缓解

- **Token 成本略增**：每个工具每次调用多出一个自然语言字段。缓解：comment 可选、简约为导向，
  schema 描述已提示简短说明。
- **MCP 远端若动态演化出 `comment` 参数**：构造时判定的透传标志可能与远端最新 schema 不一致。
  缓解：标志在 `McpTool` 构造时据当前 `remote.schema` 计算，与 tools/list 拉取同时点一致，
  常规生命周期内一致；属可接受的边界情形。
- **schema 一致性断言受影响**：既有单测（如 `tool_registry`）对 `tool_specs` 的 schema 做全等断言。
  缓解：随实现同步更新对应用例，将其改为"注入后含 comment 字段 / 豁免工具不含 comment"的语义断言。

---

## 修订记录

| 日期 | 变更摘要 |
|------|---------|
| 2026-09-12 | 初次建档：统一为工具调用增加可选 comment 字段；豁免 finish / ask_user / activate_skill；MCP 默认不透传、同名 comment 透传 |