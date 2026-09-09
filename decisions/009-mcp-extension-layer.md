# ADR-009：MCP 扩展层方案

> **状态**：Accepted
> **日期**：2026-08-07
> **关联决策**：ADR-008（Skill 扩展层方案）、ADR-001（决策存档机制）

---

## 背景与问题

- MAS-Rust 定位为云端沙箱内的通用任务智能体平台，MCP 是向生态开放能力的通道，但当前仅有 `mcp-enable` 配置占位（默认 true），无任何实际实现：Cargo.toml 无 MCP 依赖、运行时无 MCP 客户端、无 server 注册管理面。
- Tool trait + ToolRegistry 已预留"内置 + 未来 MCP/A2A 适配"的扩展位（registry 注释明确），但缺一条落地路径：server 怎么管理、工具何时注册、支持哪些传输。
- 早期调研（docs/design/方案对比.md）已选定 rmcp（官方 Rust SDK）为 MCP client 底座，本决策需确定管理范式、装配时机与传输边界。

## 决策

在 MAS-Rust 建立 MCP 扩展层，四项核心决策：

| 决策 | 内容 |
|------|------|
| 1. 管理方式 | 对齐 Skill 扩展层（ADR-008）范式：`agent_mcp_servers` 建表 + CLI `mas mcp` 增删改查（list / add / remove / enable / disable / inspect），DB 为真相源，不读配置文件 |
| 2. 装配时机 | 运行时动态装配：会话**首 turn**（LoopEngine INIT 阶段）从 DB 拉启用 server → 握手 + tools/list → 每个工具包装为 `McpTool`（实现 Tool trait）动态注册进 ToolRegistry；失败仅跳过该 server 不阻断 loop |
| 3. 传输形式 | ~~**仅支持 Streamable HTTP**（2025-06-18 稳定版）一种传输~~（**已由 [ADR-042](./042-mcp-transport-robustness.md) 取代**：扩展为 Streamable HTTP + legacy SSE 多传输 + 自动探测）；不做 stdio、不启本地子进程 server 的约束不变 |
| 4. 安全策略 | add 时连接测试 + 工具清单展示后确认；认证密钥加密存储（禁明文）；工具调用自动纳入既有 hook 审计管线 |

备选方案对比：

| 备选方案 | 优点 | 缺点 | 结论 |
|---------|------|------|------|
| DB 建表 + CLI CRUD（采纳） | 与 skill 管理范式一致、多租户隔离、运行时启停、审计留痕 | 需建表迁移 | 采纳 |
| 配置文件声明 servers 数组 | 实现最快 | 无法租户隔离、重启才生效、无审计 | 放弃 |
| 首 turn 动态装配（采纳） | 按需加载、故障隔离、配置变更下次会话生效 | 首 turn 有握手延迟（可并行化） | 采纳 |
| 启动时全量加载 | 首 turn 无延迟 | 不可用 server 拖垮启动、工具常驻膨胀上下文 | 放弃 |
| 仅 Streamable HTTP（采纳） | 匹配云端沙箱定位、实现单一、安全面小 | 无法接本地 stdio server | 采纳 |
| stdio + HTTP 双传输 | 覆盖面最广 | 沙箱内 spawn 外部进程扩大攻击面、成本高 | 放弃 |
| 2026-07-28 无状态核心 RC | 传输更简单 | RC 未转正、SDK 支持未知 | 放弃（观察项） |

## 理由

1. **管理范式与 Skill 同构**：MCP server 与 skill 同属"租户自管理的可插拔扩展"，复用 agent_skills 的建表 + 高层函数 + CLI 范式（skill_store / mas skill），租户心智一致、实现路径有既有参考，避免每类扩展各发明一套管理方式。
2. **首 turn 动态装配是云端多租户的必然**：启动时全量加载会让单个不可用 server 拖垮全部会话、且工具清单随租户不同无法预生成；首 turn 按会话按需装配，故障天然隔离，DB 启用状态变更下次会话即生效——与 Skill 的渐进式披露同理（ADR-008 理由 4）。
3. **仅 Streamable HTTP 与定位自洽**：本项目是云端沙箱，无本地子进程场景；stdio 传输在沙箱内 spawn 外部进程会显著扩大安全防线成本（进程白名单、生命周期管理），收益趋零。单传输让 rmcp 依赖面最小化（不启用 child-process feature）。
4. **2025-06-18 稳定版而非 2026-07-28 RC**：RC 未转正，rmcp 支持状态未知；表结构与管理面不受协议版本影响，升级成本收敛在传输适配器一层，可后置评审。
5. **安全前置**：MCP server 是外部网络端点，add 时连接测试 + 工具清单展示让用户在安装前知情；密钥加密存储防 DB 泄露即密钥泄露；工具调用走既有 Tool dispatch 管线，hook 审计零改造覆盖。

## 正面后果

- agent 获得生态工具接入能力：租户注册自己的服务即可被 agent 调用，无需平台侧定制开发。
- 与既有架构零冲突：`McpTool` 实现 Tool trait 进统一注册表，`tool_specs()` 自动携带注入 LLM，hook / 超时 / 审计管线全部复用，不新增运行时写入口。
- 与 Skill 正交互补：Skill 教"怎么做"，MCP 提供"能做什么"，两套扩展层管理范式一致，租户学习成本低。

## 负面后果与缓解

- **首 turn 延迟**：握手 + tools/list 在首个 REASON 之前串行完成。缓解：server 间并行握手、`mcp-max-servers` 上限（默认 10）、失败快速跳过。
- **安全面扩大**：外部端点可能投毒（恶意工具名/描述诱导模型调用）。缓解：add 时工具清单确认 + 信任留痕、调用进 hook 审计、密钥加密存储。
- **外部依赖可用性**：远程 server 故障会导致工具调用失败。缓解：失败映射 `is_error=true` 让模型自我修正、状态回写 `status=failed + last_error` 供 CLI 诊断、超时复用 tool-timeout-secs。
- **协议演进风险**：2026-07-28 RC 转正后需迁移传输层。缓解：升级路径收敛于 external/mcp 适配器，接口与注册时序不变，待 SDK 支持后单独评审。

---

## 修订记录

| 日期 | 变更摘要 |
|------|---------|
| 2026-08-07 | 初次建档（依据 docs/design/mcp-扩展层-方案设计.md） |
| 2026-08-13 | ADR-024 关联：新增 Gateway HTTP API 管理通道（与 CLI 并行，共享 mcp_store 层），MCP server CRUD 可通过前端管理 |
| 2026-08-22 | ADR-031 扩展（不推翻本决策）：MCP server 增加 `owner_user_id` 个人所有权；新增 agent↔mcp 绑定表，装配改为仅 agent 绑定集；可见性枚举仅 `仅自己可见 | 租户空间内可见`（**不上市场**，仅本租户可绑定）；明确**平台永不内置 MCP**（平台提供工具走 builtin/preset）。本决策的 DB 表管理、首 turn 动态装配、仅 Streamable HTTP、密钥加密存储等核心约束保持一致 |
| 2026-09-08 | ADR-041 修订（部分取代）：决策 3「仅 Streamable HTTP」扩展为 Streamable HTTP + legacy SSE 多传输 + 端点探测 + 工程加固；决策 1/2/4 保持不变，stdio 与本地子进程约束不变 |
