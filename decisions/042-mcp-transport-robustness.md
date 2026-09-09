# ADR-042：MCP 传输健壮性改造（多传输 + 自动探测 + 工程加固）

> **状态**：Accepted
> **日期**：2026-09-08
> **取代**：部分（Supersedes [ADR-009](./009-mcp-extension-layer.md) 决策 3「仅支持 Streamable HTTP 一种传输」；其余决策 1/2/4 约束不变）
> **关联决策**：[ADR-009](./009-mcp-extension-layer.md)（MCP 扩展层四决策）、[ADR-031](./031-agent-resource-asset-model.md)（agent↔mcp 绑定）、[ADR-024](./024-skill-mcp-gateway-api-management.md)（Gateway MCP 管理 API）

---

## 背景与问题

- **实测失败**：`http://36.137.45.225:23301/class-portrait-mcp/sse` 在 Trae / Qoder / DashScope 等智能体中可正常接入，接入 FacAI 报 `Send message error ... HTTP 405 Method Not Allowed`。
- **协议探明**：该端点 `GET /sse` 返回 `Content-Type: text/event-stream` 并下发 `event: endpoint` 事件指认消息端点，而 `POST /sse` 返回 405——这是 **legacy HTTPS+SSE 传输**（MCP schema 2024-11-05）的标准形态：GET 只读事件流 + POST 消息端点（带 `session_id`）。FacAI 现状 client 首次握手**无条件 POST 到配置 URL**，对 GET-only 端点必然 405。
- **根因不在配置，而在能力边界**：当前 `StreamableHttpClientTransport` 只认 Streamable HTTP，无自动探测、无协议降级，凡是生态中大量存在的 legacy SSE 服务都无法接入；且基线 `rmcp 3.1.2` 已移除独立 legacy SSE 客户端传输，无法仅靠配置/feature 解决。
- **系统性脆弱**：连接代码两处重复（agent 运行时 / gateway 测试）、手握手超时语义粗糙、装配串行、失败无重试、报错透传 rmcp 内部类型而不可读、`transport` 字段留白未落地。
- **对标 TRAE**：TraeCode 官方文档显示其 MCP client 支持三类传输（stdio / HTTP+SSE / Streamable HTTP），并显式声明 **HTTP with SSE Backwards Compatibility**（HTTP+SSE 向后兼容）能力 + 浏览器 OAuth（RFC 8414/7591）——这是其能接入本触发 SSE 服务的根因（用官方 TypeScript SDK 的 `SSEClientTransport` 覆盖 legacy SSE）。本决策对齐其**远程传输兼容面**（HTTP+SSE + Streamable HTTP）；stdio 维持 ADR-009 放弃、OAuth 列独立后续项，避免范围失控。

## 决策

在不更换 MCP 底座（继续基于 rmcp 上层会话）前提下，分阶段将 MCP 传输从「单一 Streamable HTTP」改造为「多传输 + 自动探测 + 工程加固」，分三阶段落地：

| 决策 | 内容 |
|------|------|
| 1. 传输能力 | MCP client 从**仅 Streamable HTTP** 扩展为同时支持 **Streamable HTTP** 与 **HTTP+SSE 向后兼容**（HTTP with SSE Backwards Compatibility，即 legacy SSE：GET 事件流 + POST 消息端点）两种传输；以自研/移植的 HTTP+SSE 客户端传输补齐（rmcp 已无内置），与 TRAE 远程传输兼容面（SSE + Streamable HTTP）对齐 |
| 2. 协议自识别 | 握手前先做轻量端**点探测**（GET 判 Content-Type）区分传输形态，并以探测结果 / 显式 `transport` 配置决定走哪条路径；探测与传输选择对上层装配接口透明 |
| 3. 报错可诊断 | 传输错误分类化：把 405 / 404 / 401 / 404 / 超时等映射为带应用语义的错误 + 故障提示（如「疑似 legacy SSE 端点 / 端点只接受 GET」），替代透传 rmcp 内部类型串 |
| 4. 工程加固 | 统一 agent 运行时与 gateway 测试的连接代码为单一入口；装配并行化握手；瞬时失败退避重试；手握手超时按阶段分层；`transport` 字段升级为枚举并落地语义 |

阶段切分（范围内交付，先亮清楚再修能力）：

| 阶段 | 范围 |
|------|------|
| Phase 0 | 端点探测 + 传输错误分类 + 可读提示（不改传输能力，先可诊断） |
| Phase 1 | legacy SSE 客户端传输接入，本服务可连可用；`transport` 枚举落地 |
| Phase 2 | 统一连接代码、并行装配、退避重试、超时分层（多 server 稳定性） |

备选方案对比：

| 备选方案 | 优点 | 缺点 | 结论 |
|---------|------|------|------|
| 自研 legacy SSE 传输（采纳） | 复用 rmcp 上层会话/工具逻辑、不换底座、可探测驱动 | 需自行实现 SSE 解析、request-id 匹配、事件循环、重连，工作量中等 | 采纳 |
| 移植第二套 MCP 栈（如 mcp-client） | 实现成熟、经验证 | 引入双轨依赖、维护面翻倍、与会话层并存复杂 | 待评估，默认不引入 |
| 仅等待 rmcp 未来版本支持 legacy SSE | 最小改动 | 无时间表、无法立即接入存量服务 | 放弃（观察项） |
| 维持单传输、仅改报错 | 风险最低 | 不解决 legacy SSE 接入这一核心诉求 | 放弃 |

## 理由

1. **传输覆盖决定生态可达性**：MCP server 的传输形态由服务方决定、非 FacAI 可控；大量现成服务走 legacy SSE（`/sse` GET-only），单一 Streamable HTTP 直接把这类服务排在接入之外，与「FacAI 定位为向生态开放能力的通道」（ADR-009 背景）矛盾。多传输补的是能力缺口而非过度设计。
2. **端点探测是必要前提，不只是体验优化**：URL 本身无法自证传输形态，探测（GET 判 Content-Type）是唯一廉价且可靠的分流依据，也是把「为何连不上」变可读的前置。
3. **不换底座、复用 rmcp 上层**：`serve()` 接受任意满足 `IntoTransport` 约束的传输，自研 legacy SSE 传输只替换外层传输后台，`RunningService` / `list_all_tools` / `call_tool` 调用面与既有 server 零破坏；避免引入第二套 MCP 栈的双轨成本。
4. **延用「由近及远、可回滚」**：Phase 0 低风险先交付可诊断性，Phase 1 才动传输能力，Phase 2 再加固多 server 场景——每一阶段独立可上线、可回退，与 FacAI 既有增量交付节奏一致。
5. **明确取代范围，避免误伤**：仅取代 ADR-009 决策 3（传输约束）；管理方式、首 turn 装配、密钥加密等其余决策保持成立，避免因一个传输边界变更而全盘重审 MCP 扩展层。

## 正面后果

- 接入面扩大：生态中 legacy SSE 类 MCP 服务（含本触发案例）可被 FacAI 正常握手与调用工具。
- 可诊断性提升：所有传输失败按语义分类给出可读原因与修复建议，运维/租户自查成本下降。
- 单一事实源：agent 运行时与 gateway 测试共享同一连接入口，传输增强一次到位、行为不再漂移。
- 多 server 稳定性提升：并行握手降低首 turn 延迟（兑现 ADR-009 理由 2「可并行化」）、退避重试降低偶发抖动误判。
- `transport` 字段从自由字符串升级为有语义的枚举，数据模型为后续扩展留出确定接线点。

## 负面后果与缓解

- **self 研发成本与出错面**：legacy SSE 需自行处理 SSE 解析、request-id 匹配、会话与重连，复杂度高于开箱传输。缓解：以 rmcp `IntoTransport` 泛型约束收口、补齐单元/集成测试、沿用既有 `transport-streamable-http-client-reqwest` 的 reqwest 栈。
- **兼容回归**：新增传输不能破坏既有 Streamable HTTP 类 server（如 `mcp_doc`）。缓解：改造保留 Streamable HTTP 路径为默认，并用现网 server 回归验证。
- **`transport` 字段存量数据**：升级为枚举需兼容既有存量字符串（`streamable_http` 兜底解析），避免历史记录读取失败或语义翻转。
- **安全面**：legacy SSE 同样面向外部网络端点，延续 ADR-009 决策 4 的密钥加密 + 工具审计覆盖，不因传输扩展放松。
- **范围膨胀**：勿把 stdio / 本地子进程纳入（沙箱内 spawn 扩大攻击面，ADR-009 明确放弃）；WebSocket 亦不纳入本期，仅 legacy SSE + Streamable HTTP。

---

## 修订记录

| 日期 | 变更摘要 |
|------|---------|
| 2026-09-08 | 初次建档：MCP 传输从「仅 Streamable HTTP」扩展为「Streamable HTTP + legacy SSE + 自动探测 + 工程加固」，取代 ADR-009 决策 3；依据 docs/research/mcp-传输健壮性分析与改造方案.md |
| 2026-09-08 | 对标 TRAE 修订：回填官方术语 **HTTP with SSE Backwards Compatibility**（HTTP+SSE 向后兼容）替代「legacy SSE」表述；决策 1 明确与 TRAE 远程传输兼容面（SSE + Streamable HTTP）对齐；在负面后果补充 OAuth（RFC 8414/7591）列为独立后续项、stdio 维持放弃 |