# 步骤 7：契约同步 + 测试归口 + 全量验收

> 文件：`spec/agent-contract.md`、`spec/database-contract.md`、`spec/api-contract.md`（行为契约）、`src/test/**`（测试归口）
> 依赖：[步骤 1-6](./README.md) 全部

---

## 目标

收口：同步行为契约（传输从「仅 Streamable HTTP」扩为「Streamable HTTP + HTTP+SSE 向后兼容 + 三态分派」）、把测试归口到 `src/test/` 并登记、跑全量验证。本步骤不产新业务逻辑，确保沉淀自洽、可回归、可提交。

---

## 行为契约同步（facai-contract 判定）

`McpTransport` 三态枚举 + 按存储值分派是**确定性行为变化**（ADR-041 明确依据），按 `coding-rule.md` §12.2 判定为「直接更新」，需同步以下契约（编码阶段由 `facai-contract` / `facai-selfcheck` 执行）：

| 契约文件 | 位置 | 变更 |
|---------|------|------|
| `spec/agent-contract.md` | §9.4 装配流程 | 「握手（Streamable HTTP + initialize）」→「按 `transport` 三态分派（`auto` 探测 / 强制态直连）→ Streamable HTTP 或 **HTTP+SSE 向后兼容**握手（+ initialize）」；补充并行装配（Semaphore）+ 瞬时错误退避重试语义 |
| `spec/database-contract.md` | `agent_mcp_servers` 行 | `transport` 列取值从「（无枚举）」细化为 `auto \| streamable_http \| sse`（DB 列仍 String，schema 层三态枚举 `McpTransport`） |
| `spec/api-contract.md` | `/mcp/create` 请求 | `CreateMcpRequest` 增可选 `transport?` 字段（`auto \| streamable_http \| sse`，缺省 `auto` 运行时探测） |

> `McpServerMeta.transport` 由 String 升三态枚举属内部类型变化（schema/mcp.rs 标注 `selfcheck:ignore-contract`，见该文件头注释），不直接暴露 API 契约；`McpApiDTO.transport` 仍为 String。仅上述 3 处行为语义需更新。

---

## 测试归口

按 test-rule（红线：归口 `src/test/`，`mod.rs` 仅登记，按功能点拆分）：

```
src/test/unit/
├── mod.rs                     ← 登记（追加以下子模块）
├── mcp_transport.rs           ← McpTransport::from_db_str/to_db_str（三态 auto/streamable_http/sse + 未知兜底 Auto）
├── mcp_probe.rs               ← probe_transport 分类 + McpConnectError::is_retryable（瞬时/确定性）+ hint
├── mcp_sse_event.rs           ← SSE 事件解析（endpoint 相对路径 join、多行 data 拼接、心跳/注释行跳过、message 入队）
├── mcp_cli_transport.rs       ← parse_transport（auto/streamable_http/sse + 非法）
└── mcp_assembly.rs            ← 截断上限 + 并发不超 assemble_concurrency + 瞬时重试后成功 + 确定性立即失败 + 解密仅一次

src/test/integration/
├── mod.rs                     ← 登记
└── mcp_sse_smoke.rs           ← mock legacy SSE server（GET endpoint/message 事件 + POST 202 异步回执）
                                → connect_and_list_tools(transport=Sse) 拉工具清单（活体演练）
```

复用现有 `mcp.rs` / `mcp_store.rs`（plan 09 已建）的相关 fixture；SSE 冒烟测试需本地起 mock legacy SSE server（`tokio::spawn` 超简 HTTP 端点，供 GET 下发 `event: endpoint`（相对路径）/`event: message` + POST 回执 202 且异步经 SSE 返回 initialize/tools-list）。

---

## 全量验收清单

- [ ] `cargo check` 通过（无编译错误）
- [ ] `cargo test --lib` 通过（含新增单测 + 集成冒烟）
- [ ] `bash .agents/skills/facai-selfcheck/scripts/selfcheck.sh --fast` 通过（依赖红线 + 契约同步 + 编译 + 测试）
- [ ] 依赖方向自检无越界输出：
  ```bash
  grep -rn -E "use crate::(agent|gateway|worker|cli)" src/shared/
  grep -rn "use crate::shared::db" src/shared/models/
  grep -rn "use crate::shared::models" src/shared/db/
  ```
- [ ] 契约同步已执行（`facai-contract`），三项入口更新后 `selfcheck` 契约检查 0 WARN
- [ ] 握手收敛验证：gateway `test_mcp_connection` 不再构造 `StreamableHttpClientTransport`（grep 确认）
- [ ] 真实 legacy SSE 服务接入：`cargo run -- mcp add http://36.137.45.225:23301/class-portrait-mcp/sse --name class-portrait --transport sse` 握手成功并打印工具清单（`--transport auto` 亦应探测为 SSE 成功）
- [ ] 回归验证：既有 Streamable HTTP 类 server（如 `doc-mcp-server`）`inspect` / `add` 仍正常，未被多传输改造破坏

---

## 设计要点

1. **契约只改行为语义不重写结构**：`transport` 字段类型在 DB 层未变，契约只需补三态枚举语义（`auto | streamable_http | sse`）与新请求字段，避免大范围改写既有契约条款（coding-rule §12.2「有明确依据直接更新」）。
2. **SSE 事件解析归 unit、冒烟归 integration**：解析是纯函数（相对路径 join、data 拼接、心跳跳过）可单测覆盖；完整握手需 mock server，归集成冒烟（test-rule §3 颗粒度 + 依赖方向）。
3. **`is_retryable` 桩测试覆盖瞬时/确定性两类**：退避重试的正确性取决于分类，单测须显式断言 NetworkUnreachable/Timeout/ServerError → true、MethodNotAllowed/NotFound/Unauthorized/Protocol → false（评审决策 2 的回归锚点）。
4. **验收以「既有 Streamable HTTP 不回归」为硬门槛**：多传输改造的核心风险是破坏已接入 server，回归用例必须与新增用例并列验证（ADR-041 负面后果「兼容回归」）。
5. **真实验证作为人工收尾而非 CI 断言**：`class-portrait-mcp` 活体接入属外部依赖，单独列为人工验收项，不纳入自动化测试（环境不可控）；验证 `auto` 与 `sse` 两条路径应均成功。

---

## 提交

验收全部通过后，按仓库既有提交风格分批提交（如：schema/store 三态 → 探测/错误分类 → 统一入口/SSE → 装配加固 → 管理路径 → 契约/测试），避免单次超大提交；提交信息说明「依据 ADR-041」。