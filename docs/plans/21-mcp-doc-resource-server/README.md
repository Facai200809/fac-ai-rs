# 计划 21：MCP Doc Resource Server（gateway 接口文档 MCP 服务）

> **决策依据**：[ADR-029](../../../decisions/029-mcp-doc-resource-server.md)（关联 ADR-009 / ADR-024）
>
> **目标**：新增独立应用层模块 `mcp_server`，以 `fac gen-doc` 生成的 openapi.yaml 为唯一真相源，提供 Streamable HTTP 传输的 MCP 服务（4 个工具：`list_endpoints` / `get_endpoint` / `get_schema` / `get_server_info`），经 CLI 子命令 `cargo run doc-mcp-server` 启动；接口增删改后重新 gen-doc + 重启即自动反映，MCP 代码零改动。
>
> **验证命令**：
> ```bash
> cargo build
> cargo test --lib
> cargo run -- gen-doc                       # 生成 openapi.yaml
> cargo run -- doc-mcp-server                # 启动服务（默认 127.0.0.1:8081，端点 /mcp）
> # 用任意 MCP 客户端（或 fac mcp add http://127.0.0.1:8081/mcp）接入验证 4 个工具
> ```

---

## 调研小结：semi-mcp 形态参考（用户要求调研）

Semi Design 的 [@douyinfe/semi-mcp](https://www.jsdelivr.com/package/npm/@douyinfe/semi-mcp)（源码：`dist/index.js` / [SKILL.md](https://raw.githubusercontent.com/DouyinFE/semi-design/main/ecosystem/semi-ui-skills/SKILL.md)、[官方说明](https://semi.design/zh-CN/start/mcp-skills)）的核心形态：

- **工具集为窄工具、按需拉取**：`get_semi_document`（componentName 缺省返回组件列表、指定则返回组件文档）、`get_component_file_list`、`get_file_code`、`get_function_code`、`get_semi_code_block`。每个工具参数极简、返回聚焦，AI 助手按调用链逐级下钻（列表 → 文档 → 代码），避免一次返回整库文档的 token 浪费。
- **传输为 stdio**（Node 工具包分发场景）。

本计划采纳其「窄工具 + 按需下钻」思想（对应 ADR-029 决策 3 的多工具拆分），但传输按 ADR-009/029 定为**仅 Streamable HTTP**（Rust 长驻服务、URL 接入、可多客户端共享）。semi-mcp 的 `get_semi_document` 缺省返回列表的模式，在本计划中对应 `list_endpoints`（可空参全量枚举）。

---

## 架构总览

```
src/
├── mcp_server/                     ← 新增应用层模块（仅依赖 shared，零 DB / 业务依赖）
│   ├── mod.rs                      ← 模块登记 + run() 入口：加载 spec → 装配 axum + rmcp 服务
│   ├── spec/
│   │   ├── mod.rs                  ← spec 子模块登记
│   │   ├── model.rs                ← 宽松 OpenAPI 解析模型（Info / PathEntry / Operation / SchemaValue…）
│   │   ├── loader.rs               ← 读 openapi.yaml → serde_yml 解析 → SpecDoc（校验 + 报错提示）
│   │   ├── index.rs                ← 内存查询索引：端点枚举 + tag/路径/方法/关键词检索
│   │   └── schema_query.rs         ← component schema 按名解析 + $ref 递归展开（循环/深度保护）
│   ├── dto.rs                      ← 4 个工具的输入 / 输出 DTO（serde）
│   └── handler.rs                  ← MCP 工具 handler（#[tool_router(server_handler)] 装配 4 工具）
├── cli/
│   ├── mod.rs                      ← +DocMcpServer 子命令登记
│   └── doc_mcp_server.rs           ← 新增：doc-mcp-server 入口（转发 mcp_server::run）
├── shared/config/
│   ├── loader.rs                   ← +doc_mcp: Option<DocMcpConfig>（可选段，缺省用默认值）
│   └── config.example.toml         ← +[doc-mcp] 段示例
├── gateway/                        ← 步骤 7（用户已确认方案 A）：gen-doc 附加鉴权元数据
│   ├── spec_auth.rs                ← 新增：annotate_auth（按中间件白名单常量打 x-auth / security）
│   ├── router.rs                   ← build_openapi 末尾调用 spec_auth::annotate_auth（纯追加）
│   └── middleware/jwt.rs、auth.rs  ← 白名单常量 PUBLIC_PATHS / SUPER_ADMIN_PATHS / ADMIN_PATHS 改 pub(crate)
├── test/unit/
│   ├── mcp_doc/                    ← 新增单测：spec_parse / endpoint_query / schema_expand
│   └── spec_auth.rs                ← 新增单测：annotate_auth / classify_path（步骤 7）
└── lib.rs                          ← +pub mod mcp_server;
Cargo.toml                          ← rmcp 增加 transport-streamable-http-server feature
ARCHITECTURE.md                     ← §2 应用层表 / §3.1 白名单 / §5 变更登记新模块
```

模块依赖方向：`cli → mcp_server → shared(config)`；`mcp_server` 不引用 gateway / agent / worker，仅读 openapi.yaml 文件。

---

## 步骤索引

| 步骤 | 文件 | 内容摘要 | 依赖 |
|------|------|---------|------|
| 1 | [01-config-cli-skeleton.md](./01-config-cli-skeleton.md) | Cargo feature + `[doc-mcp]` 配置段 + CLI 子命令 + lib.rs / ARCHITECTURE.md 登记 + mod.rs 骨架 | 无 |
| 2 | [02-spec-model.md](./02-spec-model.md) | 宽松 OpenAPI 解析模型 + loader（serde_yml 解析、容错、报错提示） | 1 |
| 3 | [03-endpoint-index.md](./03-endpoint-index.md) | 内存查询索引：list_endpoints / get_endpoint 检索逻辑 | 2 |
| 4 | [04-schema-expand.md](./04-schema-expand.md) | component schema 按名解析 + $ref 递归展开（循环 / 深度保护） | 2 |
| 5 | [05-mcp-handler-tools.md](./05-mcp-handler-tools.md) | 4 个 MCP 工具 handler + DTO（rmcp `#[tool_router]`） | 3, 4 |
| 6 | [06-http-server-assembly.md](./06-http-server-assembly.md) | axum + `nest_service("/mcp")` + StreamableHttpService 装配与启动 | 5 |
| 7 | [07-auth-metadata.md](./07-auth-metadata.md) | gateway `build_openapi` 附加鉴权元数据（`x-auth: public/jwt/admin/super_admin` + `security`/`securitySchemes`，按中间件白名单常量）；MCP 纯读 spec——**用户已确认方案 A** | 2（模型字段，仅验证用）；与 3~6 并行 |
| 8 | [08-contract-sync-acceptance.md](./08-contract-sync-acceptance.md) | 契约同步（spec/api-contract.md）+ 全量测试 + 手工验收闭环 | 6, 7 |

---

## 依赖关系图

```
步骤 1（配置 / CLI / 骨架）
  └──→ 步骤 2（宽松解析模型）
        ├──→ 步骤 3（端点检索索引） ──┐
        ├──→ 步骤 4（schema 展开） ──┤（3、4 可并行）
        │                           ↓
        └─────────────→ 步骤 5（MCP 工具 handler）→ 步骤 6（HTTP 服务装配）
步骤 7（gateway 鉴权元数据：annotate_auth + 常量 pub(crate) + 单测）
  ↑ 与步骤 2~6 完全并行（只读既有中间件常量，不依赖 mcp_server）
步骤 8（契约 + 测试 + 验收）← 汇聚步骤 6、7 产物
```

- 步骤 3 与 4 在步骤 2 之后可并行（互不依赖）。
- 步骤 7 是 gateway 侧独立改动（`annotate_auth` 纯函数 + 白名单常量可见性），与步骤 2~6 完全并行；MCP 侧读取已由步骤 2/3 预留字段，端到端验证在步骤 8。
- 步骤 8 是汇聚点，依赖 6、7。

---

## 已确认决策（用户答复）

**get_endpoint 的「鉴权要求」数据来源**（详见 [07-auth-metadata.md](./07-auth-metadata.md)）：

现状：openapi.yaml 中仅 /chat、/media 存根带 `security` 标注，namespace 框架生成的其余端点**无任何鉴权信息**；JWT 白名单（`PUBLIC_PATHS`）与角色规则（`SUPER_ADMIN_PATHS` / `ADMIN_PATHS`）是 gateway 中间件里的静态常量。

- **A（用户已确认，采纳）**：gateway `build_openapi` 按中间件白名单常量给每个 operation 附加鉴权元数据（`x-auth: public|jwt|admin|super_admin` + `security`/`securitySchemes`）；MCP 纯读 spec。鉴权规则变更只需重新 gen-doc + 重启，MCP 零改动（符合「一次编写」）；代价是需一次性小改 gateway 的 `build_openapi`（纯追加，不影响 Swagger UI 与既有消费者）。
- **B（放弃）**：MCP 内置静态鉴权映射表（路径前缀 → 鉴权要求），与中间件白名单平行维护；零 gateway 改动，但鉴权规则变更需改 MCP 代码并重新部署（与「一次编写」冲突）。
- **C（放弃）**：get_endpoint 不返回鉴权要求；实现最简，但偏离 ADR-029 决策 3 的工具描述。

> 计划已按方案 A 定稿：步骤 7 为 gateway 侧 `annotate_auth`（含单测），MCP 侧读取由步骤 2/3 预留；用户决策已同步 ADR-029 修订记录。

**doc-mcp-server 的内网接入机制（rmcp Host 校验）——方案 B（用户已确认）**：

rmcp 3.1.2 `StreamableHttpServerConfig` 默认 `allowed_hosts = ["localhost", "127.0.0.1", "::1"]`，
Host 头不在列表的请求直接 403（防 DNS rebinding），仅改 `host` 并不能放开内网接入（已实测确认，
见 [06-http-server-assembly.md](./06-http-server-assembly.md) 设计要点 2）。用户确认放开机制为**方案 B——
host 非回环时自动放开 Host 校验**：

- `host = 127.0.0.1 / ::1 / localhost`（回环）→ 保持 rmcp 默认 `allowed_hosts` 校验（ADR-029 决策 5
  安全基线不变，默认仅本机监听）；
- `host = 0.0.0.0 / :: / 具体内网 IP`（非回环）→ 自动 `disable_allowed_hosts()`（清空后 rmcp 对任意
  Host 放行，已核实 `host_is_allowed` 空表即全放行）；
- **只改 host 即达内网接入，配置面零新增**（不新增 `allowed-hosts` 配置项），符合计划原承诺与开发工具
  定位（服务仅暴露契约、无业务数据与密钥，风险可控）。

实现落在步骤 6：`is_loopback_host(host)` 纯函数判定 + 条件调用 `disable_allowed_hosts()`，并配单测
（`src/test/unit/mcp_doc/host_policy.rs`）。

---

## 约定

- **依赖方向**：`cli → mcp_server → shared`（红线）；`mcp_server` **不得** import `gateway` / `agent` / `worker` / `shared::db` / `shared::models` / `shared::redis`（零 DB 依赖，ADR-029 决策 4）。
- **import 风格**：跨模块绝对路径 `use crate::shared::config::loader::DocMcpConfig;`；`mcp_server` 内部用 `super::` / `crate::mcp_server::...`。
- **配置**：`[doc-mcp]` 为可选段（`Option<DocMcpConfig>`），缺省回退默认值（host `127.0.0.1`、port `8081`、openapi-path `openapi.yaml`）；新增配置同步 `loader.rs` + `config.example.toml`（coding-rule §6）。
- **内网接入（用户已确认方案 B）**：`[doc-mcp].host` 非回环（`0.0.0.0` / `::` / 具体内网 IP）时自动放开 rmcp Host 校验（`disable_allowed_hosts()`），回环 host 保持默认校验；只改 host 即达内网接入，配置面零新增（步骤 6）。
- **错误处理**：`anyhow::Result`；openapi.yaml 缺失 / 解析失败 → 报错退出并提示先执行 `fac gen-doc`（ADR-029 负面后果缓解）。
- **日志**：`tracing`（启动信息、工具调用统计 debug 级）；不打印完整 spec 内容。
- **注释**：中文；公开函数带 `///` 文档注释。
- **测试归口**：纯逻辑单测进 `src/test/unit/mcp_doc/`（按功能点拆文件，test-rule §2）；gateway 侧 `annotate_auth` 单测进 `src/test/unit/spec_auth.rs`；服务冒烟测试放 `src/test/integration/`。
- **复用铁律**：能复用绝不造轮子——rmcp（已有依赖，仅加 feature）、serde_yml（已有依赖）、axum/tokio（已有）全部复用；`utoipa::openapi::OpenApi` 反序列化经验证不可行（见步骤 2 设计要点 1），故自定义宽松解析模型并记录理由。
- **gateway 侧改动边界（步骤 7，用户已确认方案 A）**：`annotate_auth` 对 spec 只做**追加**（x-auth 扩展 / security / securitySchemes），不改动既有 path / schema / 描述，Swagger UI 与既有消费者零影响；白名单常量仅改可见性（`pub(crate)`），运行时鉴权行为不变。
