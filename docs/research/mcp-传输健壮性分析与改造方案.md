# MCP 传输健壮性分析与改造方案

> 类型：问题分析 + 改造方案（研究文档，非实现计划）
> 日期：2026-09-08
> 触发问题：`http://36.137.45.225:23301/class-portrait-mcp/sse` 在 Trae / Qoder / DashScope 等智能体里可正常接入，接入 fac-ai 报错：
>
> ```
> MCP server 握手失败（endpoint=.../sse）：Send message error
> Transport [...StreamableHttpClientWorker...] error:
> unexpected server response: HTTP 405 Method Not Allowed, when send initialize request
> ```

---

## 1. 结论摘要

- 该服务是一个 **legacy SSE（HTTP + EventSource）** MCP server，而 fac-ai 当前的 client 只实现了 **Streamable HTTP 传输**，且首次握手**无条件向配置 URL 发 POST**，端点对 POST 返回 405，握手即失败。
- 这不是单点配置错误，而是**系统性的健壮性缺口**：传输形态被单一硬编码，且缺少端点自识别 / 协议降级 / 报错分类能力，凡是 agent/LLM 生态里大量存在的 legacy SSE 服务都无法接入。
- 依赖层雪上加霜：基线 `rmcp 3.1.2` 已**移除**独立的 legacy SSE 客户端传输（`ws.rs` 被注释掉，无 `sse_client` 模块），Streamable HTTP 客户端也不做 GET-first 的 legacy 握手。因此修复不能只靠开一个 feature，需要自研或移植一段 legacy SSE 客户端传输。
- 本文给出分阶段改造方案：先做「探测 + 报错分类」快赢，再做「legacy SSE 传输」补齐能力，最后做「统一连接代码 / 并行装配 / 重试」等工程加固。

---

## 2. 现场证据（复现 + 协议探测）

对 `http://36.137.45.225:23301/class-portrait-mcp/sse` 实测：

| 探针 | 结果 | 含义 |
|------|------|------|
| `GET /sse` | `200 OK`，`Content-Type: text/event-stream`，`transfer-encoding: chunked` | 是 SSE 事件流端点 |
| SSE 首事件 | `event: endpoint` / `data: /class-portrait-mcp/messages/?session_id=<id>` | 老式 SSE 协议：通知客户端消息端点 |
| `POST /sse`（initialize） | `HTTP 405 Method Not Allowed` | `/sse` 只接受 GET，不接受 POST |

这正是 **legacy HTTPS+SSE 传输**（MCP schema 2024-11-05）的标准形态：一个 GET 只读事件流 + 一个 POST 消息端点（由 SSE `endpoint` 事件下发，且带 `session_id`）。

### 失败链路

fac-ai 在以下两处使用 `StreamableHttpClientTransport`（POST-first）：

1. agent 运行时装配：`src/agent/external/mcp/client.rs` 的 `connect_and_list_tools`
2. gateway 连接测试：`src/gateway/handler/business/mcp.rs` 的 `test_mcp_connection`

两者都先 `StreamableHttpClientTransportConfig::with_uri(endpoint)` 然后 `().serve(transport)`。rmcp worker 在 `run()` 里对 `config.uri` **无条件 POST initialize**（rmcp 源码 `streamable_http_client.rs`：`post_message(... config.uri, startup_request ...)`），POST 到 `/sse` 得到 405，事件上下文里以 `WorkerQuitReason::fatal` 冒泡，最终拼成 `Send message error ... unexpected server response: HTTP 405 Method Not Allowed, when send initialize request`。

即使把 `/sse` 换成标准的 Streamable HTTP 端点（如 `/mcp`），当前实现也存在大量隐性脆弱点（见 §3）。

---

## 3. 脆弱性来源归因

按层次归纳，绿色为本次直接诱因，其余是同一根因下的系统性风险。

### 3.1 传输形态硬编码（根本原因）

- **单传输**：只启用了 `transport-streamable-http-client-reqwest` 一个 feature（`Cargo.toml`），client 只认 Streamable HTTP。
- **POST-first 握手**：rmcp worker 首次请求固定 POST 到配置 URL，无法兼容 GET-only 的 legacy SSE 端点。
- **无自动探测 / 无降级**：端点 URL 本身无法自证传输形态，当前实现不探测、不 fallback，`streamable_http` 一锤定音。
- **历史遗留**：`ADR-009` 决策 3 明确「仅支持 Streamable HTTP 一种传输」，在当时是合理的范围收敛，但被当成了永久边界，未随生态暴露而重审。

### 3.2 依赖层能力缺失（rmcp 3.1.2）

- rmcp 的 `src/transport.rs` 中 `// pub mod ws;` 被注释，`transport/sse_client*` **不存在**；`client-side-sse` feature 只服务于 Streamable HTTP 内部的 SSE 流解析，**不构成**独立的 legacy SSE 客户端传输。
- 因此 legacy SSE 无法靠「开 feature / 加配置」解决，必须新增一段自研或移植的传输适配器。

### 3.3 连接代码两处重复（维护脆弱）

- `agent/external/mcp/client.rs`（运行时）与 `gateway/handler/business/mcp.rs`（测试）各写一份近乎相同的 transport 构造 + 握手 + 拉取工具逻辑。传输一旦增强，两处必须同改，极易漏改导致行为漂移。

### 3.4 报错可诊断性差

- 405 错误原样把 rmcp 内部 `WorkerTransport<...StreamableHttpClientWorker<reqwest...>>` 的类型串透传给用户，既把实现细节泄漏为噪声，又不提示「可能是 legacy SSE 端点 / 端点只接受 GET」这一最可能的原因。没有错误分类、没有带应用语义的 hint。

### 3.5 握手健壮性不足

- **超时语义粗糙**：`timeout` 一次性包住整个 `serve()`，无法区分 DNS/连接/握手/工具拉取各阶段，难定位瓶颈。
- **串行装配**：`mod.rs` 的 `load_and_register`/`load_and_register_for_agent` 逐 server `for` 循环串行握手，ADR-009 理由里写「可并行化」但未落地；`max_servers` 默认上限下 hello 风暴会放大首 turn 延迟。
- **无重试/背压**：一次性握手失败即回写 `status=failed`，无退避重试；偶发抖动直接判死，需重启会话再试。
- **无连接复用**：`McpConnection` 生命周期=单次 run，每次 run 首 turn 重新握手，资源开销大（这是 ADR-009 的一期取舍，但作为健壮性演进点应记录）。
- **半角认证盲区**：`McpAuthType` 只区分 `none/bearer/api_key`，认证细节（header 注入位置、OAuth 流程）被 rmcp 黑盒化，遇到需要先 401 引导授权流的 server 无法处理。

### 3.6 数据模型留白

- `agent_mcp_servers.transport` 字段已存在（`McpServerMeta.transport`），但被当成「本期固定 streamable_http」的字符串，无枚举约束、无查询用途，是「字段预留但语义未落地」的死权重。若要支持多传输，这恰是天然接线点。

---

## 4. 健壮性改造方案

总体思路：**不换底座、由近及远加固**——先把最快的「报错分类 + 端点探测」做成生产可用，再补传输能力，最后做工程加固。三步各自独立可交付、可回滚。

### 4.1 阶段划分与目标

| 阶段 | 目标 | 产出 | 风险 |
|------|------|------|------|
| Phase 0 | 端点类型探测 + 错误分类 + 可诊断提示 | 握手失败时给出「疑似 legacy SSE / 端点只接受 GET / DNS/超时」等**带语义的 hint**；网关与运行时报错一致 | 低 |
| Phase 1 | 补齐 **legacy SSE 客户端传输**，兼容 `GET /sse` 型 server | 该服务可正常接入并调用工具 | 中 |
| Phase 2 | 工程加固：统一连接代码、并行装配、退避重试、超时分层、连接复用 | 提升多 server 场景稳定性与首 turn 延迟 | 中 |

### 4.2 Phase 0：探测 + 报错分类（快赢）

- 在构造 transport 前，先发一次轻量 `GET`（带 `Accept: text/event-stream`）探测端点：
  - 响应 `Content-Type: text/event-stream` → **判定为 legacy SSE**，报错提示「这是 SSE 端点（GET-only），需启用 legacy SSE 传输（Phase 1）」。
  - 响应 200/202 JSON 或 SSE 但可 POST → Streamable HTTP，走既有路径。
  - 连接/DNS 失败 → 归类为「网络不可达」。
- 建一个**传输错误分类**：把 405 / 404 / 401 / 超时 映射为带应用语义的错误枚举 + 建议，替换目前的 raw 类型串透传。
- 好处：不改传输能力，先让「为什么连不上」可读、可定位，红灯变绿灯前先亮清楚。

### 4.3 Phase 1：legacy SSE 客户端传输（本次服务的真正解）

目标：对 legacy SSE server（GET `/sse` 事件流 + POST 消息端点）建立 MCP 会话。

**候选方案对比：**

| 方案 | 做法 | 优点 | 缺点 | 结论 |
|------|------|------|------|------|
| A. 自研 legacy SSE 传输适配器 | 用 reqwest + `eventsource`/自写 SSE 解析，实现 rmcp 的 `IntoTransport<RoleClient,...>`（GET 事件流 → inbound，POST 消息点 → outbound，解析 `endpoint`/`session_id`，驱动 worker 事件循环） | 复用 rmcp 上层会话/工具拉取逻辑，不换底座；与自己动作解耦 | 需自行处理 SSE 解析、request-id 匹配、事件循环、连接重连，工作量中等偏上 | **推荐** |
| B. 移植现成 legacy SSE client | 引入/移植如 `mcp-client`（1Password rust-sdk）的 SSE transport 或 rmcp 更早版本实现的 `SseClient` | 实现成熟、经验证 | 引入第二套 MCP 栈，维护面翻倍；与 rmcp 会话层双轨并存，成本高 | 待评估 |
| C. 仅依赖升级迁移 | 等 rmcp 未来版本重新提供 legacy SSE client | 最小改动 | 不可控、无明确时间表，无法立即接该服务 | 观察项 |

**方案 A 落地要点（供 Phase 1 细化）：**
- 探测结果 + 用户显式 `transport=sse` 均可作为「走 legacy SSE」的触发条件。
- 复用 rmcp 的 `RoleClient::serve(transport)` / `IntoTransport` 泛型入口：`serve` 本就可接受任意满足约束的 transport（rmcp `service.rs`：`T: IntoTransport<R,E,A>`），不破坏 `RunningService`/`list_all_tools`/`call_tool` 调用面。
- `endpoint` 事件下发的 `session_id`、POST 路径需纳入连接生命周期（drop 时清理会话）。
- 认证（`Authorization` header）需同时作用于 GET（打开事件流）与 POST（消息端点）。
- 传输枚举落地：把 `transport` 字段从自由字符串升级为枚举（`streamable_http | sse`），与探测结果互认，CLI/gateway 注册时可选显式指定。
- 至此 `client.rs` 的 `connect_and_list_tools` 改为「探测 → 按传输分派」，对上层 `assemble_server` 保持返回签名不变。

### 4.4 Phase 2：工程加固（多 server 稳定性）

- **统一连接代码**：把「构造 transport → 握手 → 拉工具」抽取为单一共享入口，agent 运行时与 gateway 测试复用它，消除两处重复（§3.3）。
- **并行装配**：`load_and_register` 内改为 `join_all`/`FuturesUnordered` 并发握手（上限仍受 `max_servers` 约束），降低首 turn 延迟（兑现 ADR-009 理由 2 的「可并行化」）。
- **退避重试**：对瞬时错误（连接重置、5xx、超时）做有限次带 jitter 的退避重试，再判死回写 `status=failed`。
- **超时分层**：把单一 `timeout` 拆为 connect / initialize / list_tools 三段，分别计数与报错。
- **连接复用**（可选演进）：跨 run 复用 `McpConnection`，按 server + 版本缓存，减少重复握手开销——需重审无状态隔离初衷，列为独立评审项。
- **认证盲区**（可选）：预留对 401 引导式授权流、`ApiKey` 自定义 header 的扩展点，先记录不实现。

---

## 5. 涉及文件清单

| 文件 | 角色 | 变更点 |
|------|------|--------|
| `src/agent/external/mcp/client.rs` | 运行时握手/工具拉取 | Phase 0 探测分类；Phase 1 传输分派；Phase 2 统一入口 |
| `src/gateway/handler/business/mcp.rs` | 网关连接测试 | Phase 0 复用统一错误分类；Phase 2 复用共享连接入口 |
| `src/agent/external/mcp/mod.rs` | 装配入口 | Phase 2 并行、重试、超时分层 |
| `src/agent/external/mcp/store.rs` | server CRUD | 传输枚举落库（Phase 1） |
| `src/shared/schema/mcp.rs` | 元数据/DTO | `transport` 字段升枚举（Phase 1） |
| `Cargo.toml` | 依赖 | 视方案 A/B 增依赖（SSE 解析等） |
| `decisions/009-mcp-extension-layer.md` | 决策基线 | 需修订「仅 Streamable HTTP」约束（接受多传输） |
| 新增：`src/agent/external/mcp/sse/` | legacy SSE 客户端传输 | Phase 1 |

---

## 6. 风险与开放问题

- **传输能力扩展范围**：是否除 legacy SSE 外还需 WebSocket / stdio（沙箱内 spawn 进程扩大攻击面，ADR-009 明确放弃）？建议本期只补 legacy SSE。
- **SSE 解析与日志**：legacy SSE 无内建重连语义（不同于现代 streamable），需写重连策略（jitter/指数退避）；本方案 A 自研需补测试。
- **RTM 与多 server 互操作**：一次改造后需用现有 `mcp_doc` server（Streamable HTTP）回归，确保不破坏已接入 server。
- **`transport` 字段既有存量数据**：升级为枚举需含兼容兜底（预留字符串解析），避免存量记录读失败。
- **是否引入第二套 MCP 栈**：方案 B（移植 `mcp-client`）利弊需在批准后单独调研论证，默认不引入。

---

## 7. 建议落地顺序（待批准）

1. 先批 **Phase 0**（探测 + 报错分类，低风险、立即可交付），让所有握手失败问题先变得可读。
2. 批准后再规划 **Phase 1**（legacy SSE 传输），针对本服务出实现与测试，回写 ADR-009 传输约束。
3. 视上线表现评估 **Phase 2** 各加固项优先级。

> 注：本文为分析 + 方案（研究性质），尚未进入实现。实现前将由决策/计划流程（ADR 修订 + 计划拆分）进一步收敛。