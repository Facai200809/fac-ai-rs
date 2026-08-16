# ADR-029：MCP Doc Resource Server（gateway 接口文档服务）

> **状态**：Accepted
> **日期**：2026-08-16
> **关联决策**：ADR-009（MCP 扩展层）、ADR-024（MCP Gateway API 管理）

---

## 背景与问题

- 前端需要接入 gateway 的全部 HTTP 端点（auth / chat / conversation / message / tenant / user / group / log / memory / skill / mcp / media 等），端点数量持续增长、请求/响应字段频繁调整；人工维护接口文档与前端类型定义成本高、易与实现漂移。
- 现状：接口契约已由 utoipa 注解在编译期生成 OpenAPI spec（`fac gen-doc` 输出 openapi.yaml，Swagger UI 在线展示），契约与代码天然同步；但前端开发者使用 AI 编程助手（Claude / Cursor 等）时，助手无法直接读取该契约，仍需人工把接口 schema 贴进上下文，接口一变又要手工同步。
- 参照：Semi Design（字节跳动）开源的 semi-mcp——一个 MCP server，向 MCP 客户端提供组件文档与组件列表查询工具（`get_semi_document`），AI 助手按需拉取组件文档即可写对组件用法，无需预置完整文档。
- 需求：平台提供类似的「文档资源 MCP 服务」（doc resource server），向 MCP 客户端暴露 gateway 接口查询与 schema 查询工具，联动 openapi.yaml；**一次编写、后续无需改动**——接口增删改后仅重新生成 spec 并重启服务即可自动反映（明确不做热更）；启动入口收敛到 CLI：`cargo run doc-mcp-server`。

## 决策

建立 MCP Doc Resource Server，五项核心决策：

| 决策 | 内容 |
|------|------|
| 1. 数据源 | 以 `fac gen-doc` 生成的 **openapi.yaml** 为唯一真相源（用户已确认）；MCP server 启动时加载解析进内存，常驻提供查询。接口变更流程 = 重新 gen-doc → 重启服务，MCP 代码零改动（明确不做热更） |
| 2. 传输 | **仅 Streamable HTTP** 一种传输（用户已确认，与 ADR-009 一致）：长驻服务、客户端以 URL 接入；不提供 stdio |
| 3. 工具集 | 接口查询与 schema 查询两类工具：`list_endpoints`（按 tag / 路径 / 方法 / 关键词检索接口列表）、`get_endpoint`（单接口完整契约：参数 / 请求体 / 响应 / 鉴权要求）、`get_schema`（按名称解析 component schema 并递归展开 $ref 字段树）、`get_server_info`（服务信息与接口统计） |
| 4. 模块归属 | 新增**独立应用层模块**承载该服务（建议命名 `mcp_server`，具体以实现计划落定），经 CLI 子命令 `doc-mcp-server` 启动（`cargo run doc-mcp-server`）；不并入 gateway 请求链路、不依赖数据库 |
| 5. 安全基线 | 仅暴露接口契约（不含业务数据与密钥）；默认本机 / 内网监听，强鉴权作为可配置项后置引入 |

备选方案对比：

**决策 1（数据源）：**

| 备选方案 | 优点 | 缺点 | 结论 |
|---------|------|------|------|
| 读 openapi.yaml 文件（采纳） | 与 gateway 运行时解耦、零 DB/业务依赖、契约单一真相源明确；「联动 openapi.yaml」即用户指定方向 | 需先 gen-doc 再重启 | 采纳 |
| 启动时内存直接生成 spec（复用 gateway::router） | 重启即最新、无需落盘 | 与 gateway 路由代码耦合、spec 来源隐式 | 放弃（用户确认：契约单一真相源优先，MCP 与 gateway 完全解耦） |
| 文件优先、缺失时自动生成 | 兼顾两者、体验最顺 | 隐式依赖 gateway 代码、行为难预期 | 放弃（用户确认：显式 gen-doc → 重启工作流，行为可预期） |

**决策 2（传输）：**

| 备选方案 | 优点 | 缺点 | 结论 |
|---------|------|------|------|
| 仅 Streamable HTTP（采纳） | 与 ADR-009 传输决策一致；长驻服务天然适配；任意 MCP 客户端 URL 接入、可多客户端共享 | 需暴露端口 | 采纳 |
| 仅 stdio（semi-mcp 风格） | 本地客户端直接 spawn、无需端口 | 依赖客户端本地路径、不可多客户端共享、与「长驻服务」形态矛盾 | 放弃 |
| 双传输 | 覆盖面最广 | 维护面翻倍、与 ADR-009 单传输原则冲突 | 放弃 |

**决策 3（工具形态）：**

| 备选方案 | 优点 | 缺点 | 结论 |
|---------|------|------|------|
| 多工具拆分（采纳） | 工具参数简单、返回聚焦、token 成本可控；AI 助手按需组合 | 工具数量多 | 采纳 |
| 单工具聚合（semi-ui 风格） | 实现最简 | 参数膨胀、一次返回过大、无关信息浪费上下文 | 放弃 |

**决策 4（模块归属）：**

| 备选方案 | 优点 | 缺点 | 结论 |
|---------|------|------|------|
| 独立应用层模块（采纳） | 独立生命周期 / 端口 / 进程、故障隔离、职责清晰 | 需按 ARCHITECTURE.md §5 登记新模块 | 采纳 |
| 并入 gateway 内部 | 复用既有 HTTP 基础设施 | 与 gateway 请求链路耦合、端口 / 中间件纠缠 | 放弃 |
| 放 cli 内部 | 无需新模块 | cli 是纯入口层，放业务违反分层定位 | 放弃 |

## 理由

1. **openapi.yaml 是既有单一真相源，MCP 只读文件即「一次编写、永久有效」**：接口契约由 utoipa 从路由与 DTO 注解自动生成，新增端点 / 修改字段无需任何 MCP 侧改动；MCP server 将文件解析为内存查询索引，接口变更后 gen-doc + 重启即自动反映——满足「后续无需改动」的诉求，且与「联动 openapi.yaml」的方向一致。MCP 与 gateway 运行时解耦，进程可独立部署，不引入 DB / 业务依赖。
2. **仅 Streamable HTTP 与既有决策和形态自洽**：ADR-009 已定调本项目 MCP 传输仅 Streamable HTTP（远程优先、云沙箱定位）；doc-mcp-server 本就是长驻服务，stdio 需要客户端本地 spawn 进程、无法多客户端共享，与「cargo run 起一个服务」的形态矛盾。semi-mcp 用 stdio 是 Node 工具包分发场景，与 Rust 长驻服务场景不同，不构成约束。
3. **多工具拆分让 AI 消费更高效**：`list_endpoints` 做窄检索、`get_endpoint` 取单接口全量、`get_schema` 递归展开 $ref 字段树——每步返回恰好够用的信息，避免单工具一次返回整个 spec 的 token 浪费；schema 展开单独成工具，是因为嵌套 $ref 时模型难以一步消费，按需展开最省上下文（「schema 和接口查询工具」即用户点名的两类工具）。
4. **独立模块承载独立服务**：文档服务有独立的端口、生命周期与故障域，不属于 gateway 请求链路；放进 gateway 会耦合中间件与端口，放进 cli 违反 cli 纯入口层定位。新增应用层模块按 ARCHITECTURE.md §5 同步登记即可。
5. **安全基线按「契约公开、数据不公开」划线**：MCP 只暴露接口形状（路径 / 参数 / schema / 鉴权要求），不含任何业务数据与密钥，风险可控；默认本机监听降低暴露面，强鉴权作为可选项后置，避免为开发期工具过早引入认证复杂度。

## 正面后果

- 前端 AI 接入成本大幅下降：编程助手直接查询接口契约与 schema，无需人工贴文档，前端类型定义可据此自动生成。
- 一次编写、永久有效：接口增删改只影响 spec 生成结果，MCP 工具代码不变；gen-doc + 重启即更新。
- 与既有资产零冲突：复用 gen-doc / utoipa 链路，Swagger UI 与 MCP 查询同一 spec 源，天然一致，无第二份接口清单需要维护。
- 独立进程、无 DB 依赖，故障不影响 gateway，可独立部署。

## 负面后果与缓解

- **依赖 openapi.yaml 存在且最新**：文件缺失或过期时查询返回空 / 旧契约。缓解：启动时校验文件存在性与可解析性，缺失即报错退出并提示先执行 `fac gen-doc`；spec 生成时间戳随查询返回，辅助客户端判断新旧。
- **接口变更需重启而非热更**：变更后需重新 gen-doc 并重启服务。缓解：用户已明确接受此约束（「无需热更，每次接口有变动我会重启服务」）；启动开销秒级。
- **暴露全部接口面**：MCP 可枚举 gateway 全部端点（含内部管理端点）。缓解：默认仅本机 / 内网监听；鉴权需求出现时按可配置项后置引入。
- **架构登记成本**：新增应用层模块必须同步更新 ARCHITECTURE.md（§5 强制），并新增 CLI 子命令与对应配置项（config.toml / config.example.toml / loader.rs 三处同步，coding-rule §6）。

---

## 修订记录

| 日期 | 变更摘要 |
|------|---------|
| 2026-08-16 | 初次建档：确立 openapi.yaml 驱动的 gateway 接口文档 MCP 服务（数据源 / 传输 / 工具集 / 模块归属 / 安全基线五项决策） |
| 2026-08-16 | 用户确认两项核心决策：① 数据源=启动读取 openapi.yaml（由 fac gen-doc 生成，接口变动后先 gen-doc 再重启服务，MCP 与 gateway 代码完全解耦）；② 传输=仅 Streamable HTTP（与 ADR-009 一致，长驻服务按 URL 接入任意 MCP 客户端、可多客户端共享）。备选方案定稿为放弃 |
| 2026-08-16 | 用户确认「get_endpoint 鉴权要求」数据来源（决策 3 细化）：方案 A 采纳——gateway build_openapi 按中间件白名单常量（PUBLIC_PATHS / SUPER_ADMIN_PATHS / ADMIN_PATHS）给每个 operation 附加鉴权元数据（x-auth: public/jwt/admin/super_admin + security/securitySchemes），MCP 纯读 spec；鉴权规则变更 = 重新 gen-doc + 重启，MCP 零改动（符合「一次编写」）。备选方案 B（MCP 内置静态映射表，与中间件平行维护）/ C（不返回鉴权要求）放弃。实现细节归 docs/plans/21-mcp-doc-resource-server/ |
