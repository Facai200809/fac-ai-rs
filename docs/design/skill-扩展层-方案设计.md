# MAS-Rust Skill 扩展层方案设计

> 本文档基于 2026-08 对 Agent Skills 开放标准、主流客户端实现与生态趋势的调研，给出 MAS-Rust 的 skill 扩展层设计方案。
>
> **文档性质**：方案设计（调研 + 设计决策）。设计确认后，由 `/mas-decision` 建档为 ADR，由 `/mas-plan` 拆分为实现计划。

---

## 〇、定位澄清：Skill 是什么、不是什么

**Skill（技能）= 可插拔的行为指令包**：一个目录 + `SKILL.md`（YAML frontmatter 元数据 + Markdown 指令正文），可捆绑脚本（scripts/）、参考文档（references/）、资源（assets/）。它封装的是**程序性知识**（procedural knowledge）——"某类任务怎么做"，而非"能做什么事"。

与项目既有概念的边界：

| 概念 | 回答的问题 | 形态 | 与 Skill 的关系 |
|------|-----------|------|----------------|
| **Tool**（内置/MCP） | 能执行什么动作 | 函数式接口（name + schema + call） | Skill 的指令告诉模型**何时、如何组合**工具 |
| **MCP** | 远程能力如何接入 | 远程工具注册 | 正交；Skill 可教模型"用哪几个 MCP 工具、按什么顺序" |
| **A2A** | 外部 agent 如何协作 | 远程 agent 注册 | 正交；Skill 可封装跨 agent 协作流程 |
| **Skill** | 这类任务怎么做 | 指令 + 脚本 + 资源包 | —— |
| **规则（rules）** | 哪些约束永远生效 | `trigger: always_on` 的指令 | Skill 按需加载；规则常驻上下文，两者加载时机不同 |

**MAS-Rust 定位回顾**（master-loop 决策）：云端沙箱内的通用任务智能体平台。这个定位直接决定了 skill 供给方式（见 §2.2）——沙箱内没有用户文件系统可扫描，本地客户端"扫 `~/.agents/skills/`"的做法不成立。

---

## 一、调研结论：Agent Skills 已成为事实上的开放标准

### 1.1 标准演进

- **2025-10**：Anthropic 发布 Agent Skills，Claude.ai / Claude Code / Claude Agent SDK 全系支持
- **2025-12-18**：Anthropic 将 Agent Skills 发布为**开放标准**（agentskills.io），与 MCP 同样走开放治理路线
- **2026 生态现状**：40+ 客户端支持（Claude Code、Gemini CLI、Cursor、VS Code、GitHub Copilot、Codex、OpenHands、OpenCode、Goose、Roo Code、TRAE、Spring AI、Databricks Genie Code、**ZeroClaw（Rust-first agent runtime）** 等）；出现 marketplace 基础设施（skills.sh、Claude Code plugin marketplace、OpenClaw Skills Marketplace）；Nacos 等中间件开始支持企业级 skill 注册治理

### 1.2 规范要点（agentskills.io Specification）

**目录结构**：skill 是一个目录，至少包含 `SKILL.md`：

```
skill-name/
├── SKILL.md          # 必需：元数据 + 指令
├── scripts/          # 可选：可执行代码
├── references/       # 可选：按需读取的文档
├── assets/           # 可选：模板、静态资源
└── ...
```

**Frontmatter 字段**：

| 字段 | 必填 | 约束 |
|------|:---:|------|
| `name` | ✓ | 1-64 字符；仅小写字母、数字、连字符；不能以连字符开头/结尾、不能连续连字符；**必须与父目录名一致** |
| `description` | ✓ | 1-1024 字符；描述"做什么 + 何时用"，包含触发关键词 |
| `license` | - | 许可证名或引用 |
| `compatibility` | - | 环境要求（目标产品、系统依赖、网络需求） |
| `metadata` | - | 任意 key-value（作者、版本等） |
| `allowed-tools` | - | 空格分隔的预批准工具白名单（**实验性**） |

**渐进式披露（Progressive Disclosure）三级加载**——整个标准的核心设计原则：

| 层级 | 内容 | 加载时机 | Token 成本 |
|------|------|---------|-----------|
| 1. Catalog | name + description | 会话启动 | ~50-100 tokens/个 |
| 2. Instructions | 完整 SKILL.md 正文 | skill 被激活时 | < 5000 tokens（推荐） |
| 3. Resources | scripts / references / assets | 指令引用时 | 按需 |

推荐 SKILL.md 保持 < 500 行；引用文件用相对路径、保持一层深。

### 1.3 客户端实现共识（官方实现指南五步）

1. **Discover**：按作用域扫描（project / user / org / built-in）；`.agents/skills/` 成为跨客户端互操作约定；project 覆盖 user 同名冲突；云沙箱 agent 需改用**内置打包 / 远程注册表 / 上传供给**
2. **Parse**：提取 frontmatter；宽松校验（name 不匹配目录仅 warn；description 缺失才跳过）；malformed YAML 兜底
3. **Disclose**：catalog 注入 system prompt（或专用激活工具的描述中）；禁用 skill 从 catalog 完全隐藏；无 skill 时不输出空 catalog
4. **Activate**：模型驱动（file-read 或专用 `activate_skill` 工具）或用户显式（slash 命令）；专用工具应剥 frontmatter、结构化包装、列出资源清单但不预读；工具 schema 用 enum 约束 skill 名防幻觉
5. **Maintain**：skill 内容**豁免上下文压缩**（被压缩会静默降级）；激活去重；高级模式可子代理隔离执行

### 1.4 2026 趋势

- **标准化收敛**：Anthropic 开放标准 + 多厂商跟进，SKILL.md 正在成为跨产品事实格式（类似 .env / AGENTS.md 的收敛路径）
- **企业级治理**：skill 从个人玩法走向能力资产——版本、作者、审计、注册中心（Nacos skill registry、Atlan enterprise skills governance、微软开源 174 个企业级实践 skills）
- **Skill 与 MCP 分工明确**：MCP 管"能干啥"（工具接入），Skill 管"咋干"（工作流知识）；两者互补而非替代
- **安全前置**：官方明确警告恶意 skill 注入风险（指令投毒、数据外泄），建议仅信任来源 + 安装前审计

### 1.5 与 MAS-Rust 现状的契合点

| 项目现状 | 对 skill 设计的意义 |
|---------|-------------------|
| 已有 `skill-enable` 配置项（未接入） | 开关已预留，本设计直接激活 |
| 目录规划预留 `external/skill/`（master-loop 计划） | 落位明确 |
| **Deno 脚本沙箱 + 依赖白名单 + 静态校验**（run_script） | skill 捆绑的 scripts 可复用整套执行防线；标准推荐语言含 JavaScript，与 Deno 天然契合 |
| Tool trait + ToolRegistry + ToolSpec | `activate_skill` 可直接实现为 Tool，走既有注册/注入/调度管线 |
| Hook 引擎（PreToolUse/PostToolUse） | skill 激活与脚本执行可纳入审计与拦截 |
| 上下文管理（ADR-002 三组件挂点、max-context-window） | skill 内容保护可挂既有挂点 |
| `.agents/skills/` 已用 SKILL.md 管理开发流程技能 | 格式已在本项目验证，运行时技能与其格式同源，工具链可复用 |

---

## 二、核心设计决策

### 决策 1：遵循 Agent Skills 开放标准，不做自研格式

SKILL.md 格式、frontmatter 字段、目录约定、命名约束全部对齐 agentskills.io 规范。

- 收益：生态互操作（生态中已有数千个现成 skill 可直接安装）、工具链复用（`skills-ref` 校验库）、心智成本低（团队已在 `.agents/skills/` 使用该格式）
- 代价：放弃"与项目深度耦合的自研格式"的灵活性——但 skill 本质是纯文本指令包，标准格式已足够

### 决策 2：云端沙箱适配——三来源供给，不做本地文件系统扫描

本地客户端扫描 `~/.agents/skills/` 的做法在云端沙箱不成立。按信任与可得性设计三个供给来源：

| 来源 | 供给方式 | 信任级 | 适用场景 |
|------|---------|:---:|---------|
| **内置（built-in）** | 随部署产物静态打包（编译期嵌入 / 部署目录） | 高 | 平台通用能力（数据分析、文档处理等），每会话可用 |
| **租户/用户级** | 通过 CLI / gateway 上传，元数据入 DB、资源落沙箱存储 | 中 | 租户自定义工作流（品牌规范、业务手册） |
| **远程（registry/Git URL）** | `skill install <git-url>` 拉取（一期 Git URL，二期 registry） | 低 | 生态安装 |

此外：agent 的任务工作区（workspace）内若存在 `.agents/skills/`（随项目代码带入），**默认不加载**，需用户显式启用并确认信任——与官方对不可信项目注入的警告一致。

### 决策 3：激活机制——专用 `activate_skill` 工具为主，用户显式激活为辅

不采用"模型用文件读取工具读 SKILL.md"的模式（官方两种模式之一），原因：

- 云端沙箱中模型没有通用文件读取能力（read_data 限 workspace，且不应暴露 skill 存储路径为任意文件访问）
- 专用工具可控制返回内容（剥 frontmatter）、结构化包装、校验权限、记录审计——与现有 Tool 管线无缝集成

```
模型驱动（主）：  catalog 命中 → LLM 调用 activate_skill(name) → 返回 body + 资源清单
用户显式（辅）：  用户消息以 /skill-name 开头 → 网关/入口层拦截 → 直接注入（LLM 不参与决策）
```

`activate_skill` 的 schema 中 `name` 参数用 **enum 枚举全部可用 skill 名**（防模型幻觉不存在的 skill）；无可用 skill 时不注册该工具（对应官方"无 skill 不注册"指引）。

### 决策 4：渐进式披露三级落地

| 层级 | 落地方式 |
|------|---------|
| Catalog | 会话 INIT 时注入 system prompt（挂在既有 system prompt 组装点），格式为 `<available_skills>` 列表 + 简短行为指令 |
| 指令 | `activate_skill` 工具返回剥掉 frontmatter 的 body，用 `<skill_content name=...>` 结构化包装，附资源清单（不预读） |
| 资源 | 模型按需通过既有 `read_data`（允许 skill 资源路径）读取 references/assets，通过 `run_script` 执行 scripts |

### 决策 5：安全——信任分级 + Deno 防线复用 + hook 审计

- **信任分级**：built-in > 租户上传 > 远程拉取 > 项目 workspace 内（默认禁用）。低信任来源的 skill 加载前需显式确认，激活时打审计日志
- **脚本执行**：skill 的 scripts/ 由 `run_script` 执行，自动继承 Deno 依赖白名单 + 路径边界 + 静态校验（不额外开新通道）
- **allowed-tools 从严**：标准中该字段是实验性建议；本项目**强制**——skill 若声明 `allowed-tools`，执行其捆绑脚本/要求调用工具时校验；未声明的按默认策略（可用全部只读工具 + run_script）
- **hook 审计**：`activate_skill` 调用、skill 脚本执行均走 PreToolUse/PostToolUse hook，写入既有工具审计（agent_tool_executions）

---

## 三、Skill 格式与目录规范（对外契约）

### 3.1 运行时 skill 存储布局

```
{workspace_root}/skills/             ← 运行时技能根（按部署共享）
├── builtin/                         ← 决策 2 的内置包（部署产物自带）
│   └── data-analysis/
│       └── SKILL.md
└── tenant-{tenant_id}/              ← 租户级（上传/安装落位）
    └── pdf-processing/
        ├── SKILL.md
        ├── scripts/
        │   └── extract.ts
        └── references/
            └── REFERENCE.md
```

代码目录规划沿用 master-loop 计划：`src/agent/external/skill/`（external 目录预留位）。

### 3.2 SKILL.md 格式

对齐开放标准，扩展两个字段（放 `metadata` 下，不破坏标准）：

```markdown
---
name: data-analysis
description: 对 CSV/JSON 数据做聚合统计与可视化。当用户要求分析数据、生成图表、输出摘要时使用。
metadata:
  version: "1.2.0"
  author: platform
  trust: builtin
---
# 数据分析
## 步骤
1. 用 run_script 加载 scripts/aggregate.ts 对数据聚合
2. 用 read_data 读结果，向用户输出摘要
## 常见边界情况
...
```

字段规则（校验器实现，对齐 skills-ref）：

- `name`：1-64 字符、小写字母数字+连字符、必须与目录名一致 → **FAIL**（注册拒绝）
- `description`：1-1024 字符、非空 → 缺失时**跳过该 skill** 并记日志
- 其余字段：宽松校验，仅 warn
- 脚本语言：**仅支持 JavaScript/TypeScript**（Deno 运行时），Python/Bash 不支持——这是沙箱定位的硬约束，写入 compatibility 建议由作者声明

### 3.3 数据存储

- **元数据**：新增 `agent_skills` 表（sea-orm Entity），字段：id、tenant_id、name、description、body_path、source（builtin/tenant/remote）、version、trust_level、enabled、created_at、updated_at。Catalog 构建直接读表（内置技能在部署初始化时写入）
- **资源文件**：落沙箱文件系统（上述存储布局），不塞 DB——scripts 需要可执行路径，DB 只存元数据

---

## 四、运行时架构

### 4.1 模块划分（`src/agent/external/skill/`）

```
skill/
├── mod.rs             对外出口：SkillManager
├── loader.rs          发现 + 解析 + 校验（ScanSkillDirs → ParseFrontmatter → Validate）
├── catalog.rs         SkillCatalog：name → SkillMeta（内存 map，启动构建）
├── activator.rs       activate_skill 工具实现（Tool trait）
├── store.rs           agent_skills 表读写（走 shared 层高层函数，agent 不碰 Entity）
└── builtin.rs         内置技能清单（编译期常量，初始化落库）
```

依赖方向遵守红线：`agent/external/skill → shared`，不反向；DB 访问全部经 `shared/db/` 高层函数（复用 agent_store 模式）。

### 4.2 生命周期数据流

```
启动/会话初始化（INIT 相位，挂 ADR-002 挂点）：
  loader.scan() → 解析校验 → catalog.build()
  → catalog 条目序列化为 <available_skills> 注入 system prompt（仅 name + description）
  → ToolRegistry 注册 activate_skill（name 参数为 enum；无 skill 时不注册）

运行中（REASON → tool_use → DISPATCH 标准循环）：
  LLM 判定任务命中 → activate_skill(name)
    → 校验信任/启用状态 → 读 body（剥 frontmatter）→ 结构化包装 + 资源清单
    → 返回 ToolResult（is_error=false）→ 注入上下文（标记 protected）
  → 后续轮次按需 read_data 读 references / run_script 执行 scripts
  → PostToolUse hook 审计激活记录
```

### 4.3 与既有系统的集成点

| 集成点 | 位置 | 改动 |
|--------|------|------|
| system prompt 组装 | `session.rs` ConversationHistory | 追加 skills catalog 段 |
| 工具注册 | ToolRegistry | 注册 `activate_skill`（名称参数 enum） |
| 上下文压缩保护 | 上下文管理挂点（ADR-002） | skill 内容标记 protected，压缩跳过 |
| 激活去重 | session 内 SkillActivationTracker | 已激活 skill 重复调用直接返回"已加载"提示 |
| 审计 | hook + agent_tool_executions | activate_skill 与脚本执行走既有审计 |
| 配置 | `AgentConfig` | 激活 `skill_enable`（已有字段）+ 新增 `skill-remote-enabled`（远程安装开关） |

### 4.4 配置项

```toml
[agent]
skill-enable = true              # 已有字段，本设计激活（默认 true 维持现状）
skill-remote-enabled = false     # 新增：是否允许远程安装（安全默认关）
skill-max-catalog = 50           # 新增：catalog 上限，防注入膨胀
```

### 4.5 CLI 管理命令

```
mas skill list                    # 列出可用技能（含来源/信任级/启用状态）
mas skill install <git-url>       # 安装远程技能（受 skill-remote-enabled 约束）
mas skill remove <name>           # 移除租户级技能
mas skill audit <name>            # 审计技能（frontmatter 校验 + 脚本静态检查）
```

对话内显式激活：用户消息以 `/skill-name` 开头时，入口层（CLI/gateway）拦截并直接注入，不进 LLM 决策。

---

## 五、明确不做（一期边界）

| 能力 | 不做理由 |
|------|---------|
| Marketplace / 技能市场建设 | 只消费生态，不建市场；二期评估对接现有 marketplace |
| Agent 自创/自编辑 skill | 官方路线图方向，一期无此需求（mas 工具链的 skill 属外部流程，不在此范围） |
| 非 Deno 脚本语言（Python/Bash） | 沙箱定位硬约束，与 run_script 白名单一致 |
| skill 自动版本升级 | 版本策略按 tenant 显式控制，避免静默行为漂移 |
| workspace 内 `.agents/skills/` 自动加载 | 不可信注入风险，需显式启用 |
| 组织级（跨租户）技能治理面板 | 有 DB 元数据基础，UI 归 web-panel 二期 |

---

## 六、实施路线建议（供 `/mas-plan` 拆分）

| 阶段 | 内容 | 验证标准 |
|------|------|---------|
| **阶段 1：最小闭环** | loader + catalog + `activate_skill` 工具 + 2 个内置技能 + catalog 注入 system prompt | CLI 内存模式跑通"模型激活技能 → 执行捆绑脚本"全链路 |
| **阶段 2：多租户管理** | agent_skills 表 + 上传接口 + CLI 管理命令 + 信任分级 + hook 审计 | 租户上传技能、启用/停用、审计可查 |
| **阶段 3：生态接入** | 远程 Git URL 安装 + workspace 显式信任加载 + 资源路径读取权限放开 | 安装生态技能并运行 |

每阶段独立可交付、可回滚，避免一次性大爆炸。

---

## 七、参考来源

- [Agent Skills Specification（agentskills.io）](https://agentskills.io/specification.md)
- [How to add skills support to your agent（agentskills.io 实现指南）](https://agentskills.io/client-implementation/adding-skills-support.md)
- [Best practices for skill creators（agentskills.io）](https://agentskills.io/skill-creation/best-practices.md)
- [Equipping agents for the real world with Agent Skills（Anthropic Engineering Blog, 2025-10）](https://anthropic.com/engineering/equipping-agents-for-the-real-world-with-agent-skills)
- [anthropics/skills 仓库与示例技能](https://github.com/anthropics/skills)
- [ZeroClaw Skills 文档（Rust-first agent runtime 参考实现）](https://docs.zeroclawlabs.ai/master/en/tools/skills.html)
- [Agent Skills Client Showcase（生态支持清单）](https://agentskills.io/clients.md)
- 企业级治理参考：[Nacos Skill Registry](https://nacos.io/docs/latest/manual/user/ai/skill-registry/)、[Atlan Enterprise Skills Governance](https://atlan.com/know/what-are-enterprise-skills/)、[MCP 与 Skills 分工解读](https://post.m.smzdm.com/p/ae69dm74/)
