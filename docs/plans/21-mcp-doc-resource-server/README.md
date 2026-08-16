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
├── gateway/
│   └── router.rs                   ← 步骤 7（待用户确认）：build_openapi 后处理附加鉴权元数据
├── test/unit/mcp_doc/              ← 新增单测：spec_parse / endpoint_query / schema_expand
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
| 7 | [07-auth-metadata.md](./07-auth-metadata.md) | get_endpoint 鉴权要求：gateway spec 附加鉴权元数据（**待用户决策**，备选：MCP 内置静态表） | 2 |
| 8 | [08-contract-sync-acceptance.md](./08-contract-sync-acceptance.md) | 契约同步（spec/api-contract.md）+ 全量测试 + 手工验收闭环 | 6, 7 |

---

## 依赖关系图

```
步骤 1（配置 / CLI / 骨架）
  └──→ 步骤 2（宽松解析模型）
        ├──→ 步骤 3（端点检索索引） ──┐
        ├──→ 步骤 4（schema 展开） ──┤（3、4 可并行）
        │                            ↓
        └──→ 步骤 7（鉴权元数据）──→ 步骤 5（MCP 工具 handler）
                                         ↓
                                      步骤 6（HTTP 服务装配）
                                         ↓
                                      步骤 8（契约 + 测试 + 验收）
```

- 步骤 3 与 4 在步骤 2 之后可并行（互不依赖）。
- 步骤 7 与 3~6 无强依赖（只依赖步骤 2 的模型字段 + 步骤 5 的 get_endpoint 输出），可并行开发；**但步骤 7 的方案需用户先拍板**（见 README「待用户决策」）。
- 步骤 8 是汇聚点，依赖 6、7。

---

## 待用户决策

**get_endpoint 的「鉴权要求」数据来源**（详见 [07-auth-metadata.md](./07-auth-metadata.md)）：

现状：openapi.yaml 中仅 /chat、/media 存根带 `security` 标注，namespace 框架生成的其余端点**无任何鉴权信息**；JWT 白名单（`PUBLIC_PATHS`）与角色规则（`SUPER_ADMIN_PATHS` / `ADMIN_PATHS`）是 gateway 中间件里的静态常量。要让 MCP 返回准确的鉴权要求，需在以下方案中选一：

- **A（推荐）**：gateway `build_openapi` 按中间件白名单常量给每个 operation 附加鉴权元数据（`x-auth: public|jwt|admin|super_admin` + `security`/`securitySchemes`）；MCP 纯读 spec。鉴权规则变更只需重新 gen-doc + 重启，MCP 零改动（符合「一次编写」）。
- **B**：MCP 内置静态鉴权映射表（路径前缀 → 鉴权要求），与中间件白名单平行维护；零 gateway 改动，但鉴权规则变更需改 MCP 代码并重新部署（与「一次编写」冲突）。
- **C**：get_endpoint 不返回鉴权要求；实现最简，但偏离 ADR-029 决策 3 的工具描述。

> 计划按选项 A 编写主路径，备选 B 的改动点在 07-auth-metadata.md 中单独标注；用户答复后按需修订该步。

---

## 约定

- **依赖方向**：`cli → mcp_server → shared`（红线）；`mcp_server` **不得** import `gateway` / `agent` / `worker` / `shared::db` / `shared::models` / `shared::redis`（零 DB 依赖，ADR-029 决策 4）。
- **import 风格**：跨模块绝对路径 `use crate::shared::config::loader::DocMcpConfig;`；`mcp_server` 内部用 `super::` / `crate::mcp_server::...`。
- **配置**：`[doc-mcp]` 为可选段（`Option<DocMcpConfig>`），缺省回退默认值（host `127.0.0.1`、port `8081`、openapi-path `openapi.yaml`）；新增配置同步 `loader.rs` + `config.example.toml`（coding-rule §6）。
- **错误处理**：`anyhow::Result`；openapi.yaml 缺失 / 解析失败 → 报错退出并提示先执行 `fac gen-doc`（ADR-029 负面后果缓解）。
- **日志**：`tracing`（启动信息、工具调用统计 debug 级）；不打印完整 spec 内容。
- **注释**：中文；公开函数带 `///` 文档注释。
- **测试归口**：纯逻辑单测进 `src/test/unit/mcp_doc/`（按功能点拆文件，test-rule §2）；服务冒烟测试放 `src/test/integration/`。
- **复用铁律**：能复用绝不造轮子——rmcp（已有依赖，仅加 feature）、serde_yml（已有依赖）、axum/tokio（已有）全部复用；`utoipa::openapi::OpenApi` 反序列化经验证不可行（见步骤 2 设计要点 1），故自定义宽松解析模型并记录理由。
