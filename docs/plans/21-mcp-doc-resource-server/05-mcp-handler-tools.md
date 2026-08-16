# 步骤 5：MCP 工具 handler 与 DTO（4 个工具）

> 文件：`src/mcp_server/dto.rs`（新增）、`src/mcp_server/handler.rs`（新增）、`src/mcp_server/spec/mod.rs`（登记 index/schema_query）
> 依赖：[步骤 3](./03-endpoint-index.md)（端点检索）、[步骤 4](./04-schema-expand.md)（schema 展开）

---

## 目标

定义 4 个 MCP 工具（`list_endpoints` / `get_endpoint` / `get_schema` / `get_server_info`）的输入输出 DTO，并用 rmcp 的 `#[tool_router(server_handler)]` 宏把工具方法装配为 `ServerHandler` 实现——工具名、参数、返回与 ADR-029 决策 3 完全对齐，全部实现为对步骤 3/4 纯查询函数的薄封装（无 IO）。

---

## 模块结构

```
src/mcp_server/
├── dto.rs               ← 4 工具输入 / 输出 DTO（serde Serialize/Deserialize + schemars）
├── handler.rs           ← DocMcpHandler（持有 Arc<EndpointIndex> + Arc<SchemaResolver>）
└── spec/mod.rs          ← +pub mod index; +pub mod schema_query;
```

---

## 核心定义

### dto.rs：工具输入 / 输出

> rmcp `#[tool]` 宏要求参数经 `Parameters<T>` 包装且 `T: Deserialize + ToSchema`（rmcp 复用 schemars 生成 input_schema）；输出经 `Json<T>` 包装（JSON 文本内容）。DTO 全部为扁平结构，字段可空。

```rust
use rmcp::schemars::JsonSchema;   // rmcp 重导出 schemars（server feature 启用）；但 #[derive(JsonSchema)]
                                   // 宏生成代码以 `::schemars` 引用该 crate，故 Cargo.toml 仍须声明直接依赖
                                   // （schemars = "1"，版本与 rmcp 3.1.2 锁定的 1.x 对齐，理由见 Cargo.toml 注释）
use serde::{Deserialize, Serialize};

/// list_endpoints 输入（全可选；空 = 枚举全部）
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct ListEndpointsParams {
    /// 按 tag 精确过滤（如 "chat"；可用 get_server_info 查看全部 tag）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    /// 路径子串匹配（大小写不敏感，如 "message"）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// HTTP 方法精确匹配（GET/POST/PUT/DELETE，大小写不敏感）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    /// 关键词（匹配接口名/摘要/描述，大小写不敏感）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keyword: Option<String>,
    /// 返回条数上限（默认 50，最大 200）
    #[serde(default = "default_limit")]
    pub limit: usize,
}

/// get_endpoint 输入（method + path 唯一标识接口）
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct GetEndpointParams {
    /// HTTP 方法（GET/POST/PUT/DELETE）
    pub method: String,
    /// 完整路径（如 "/message/create"，含前缀）
    pub path: String,
}

/// get_schema 输入
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct GetSchemaParams {
    /// component schema 名称（如 "UserDTO"；不含 #/components/schemas/ 前缀）
    pub name: String,
    /// 展开最大深度（默认 5，上限 10）
    #[serde(default = "default_depth")]
    pub depth: usize,
}

/// get_server_info 输入（无参数）
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct GetServerInfoParams {}

// ── 输出：统一为可 JSON 序列化的结构，经 Json<T> 包裹返回 ──

/// get_server_info 输出：服务信息 + spec 统计 + tag 清单
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ServerInfoResult {
    /// spec info.title
    pub title: String,
    /// spec info.version
    pub version: String,
    /// spec info.description（可空）
    pub description: Option<String>,
    /// openapi.yaml 路径
    pub spec_file: String,
    /// spec 文件最后修改时间（ISO8601，判断新旧）
    pub spec_updated_at: String,
    /// 端点总数
    pub endpoint_count: usize,
    /// schema 组件总数
    pub schema_count: usize,
    /// tag 清单（name + 端点数，供 list_endpoints 过滤参考）
    pub tags: Vec<TagStat>,
}

/// 单 tag 统计
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct TagStat {
    pub name: String,
    pub endpoint_count: usize,
}
```

> `list_endpoints` / `get_endpoint` / `get_schema` 的输出直接复用步骤 3/4 的 `EndpointSummary` / `EndpointDetail` / `serde_json::Value`（均为 `Serialize`），工具层只做包装，不再定义重复输出类型。

### handler.rs

```rust
use std::sync::Arc;

// rmcp 3.1.2 实际导出路径（review 修正，见设计要点 7）：
// - Parameters 在 rmcp::handler::server::wrapper::Parameters（rmcp::tool 不重导出）
// - Json 在 crate 根（rmcp::Json）；错误类型是 ErrorData（无 rmcp::Error 别名）
// - RoleServer 在 crate 根（rmcp::RoleServer），不存在 rmcp::serve_server 模块（serve_server 是函数）
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::{ErrorData as McpError, Json, RoleServer, ServerHandler, tool, tool_router};

use crate::mcp_server::dto::{GetEndpointParams, GetSchemaParams, GetServerInfoParams, ListEndpointsParams, ServerInfoResult};
use crate::mcp_server::spec::index::{EndpointFilter, EndpointIndex};
use crate::mcp_server::spec::schema_query::{ExpandOptions, SchemaResolver};

/// Doc MCP 服务 handler：4 个工具 + server 信息。
///
/// 持有只读查询索引（Arc 共享），每次工具调用均为纯内存查询。
#[derive(Debug, Clone)]
pub struct DocMcpHandler {
    index: Arc<EndpointIndex>,
    resolver: Arc<SchemaResolver>,
    /// spec 元信息（title/version/description/path/mtime/统计）
    meta: Arc<ServerMeta>,
}

/// 服务级元信息（由 loader 解析时一并收集）
#[derive(Debug, Clone)]
pub struct ServerMeta {
    pub title: String,
    pub version: String,
    pub description: Option<String>,
    pub spec_file: String,
    pub spec_updated_at: String,
    pub schema_count: usize,
}

impl DocMcpHandler {
    pub fn new(index: Arc<EndpointIndex>, resolver: Arc<SchemaResolver>, meta: Arc<ServerMeta>) -> Self { { ... } }
}

#[tool_router(server_handler)]
impl DocMcpHandler {
    /// 按 tag / 路径 / 方法 / 关键词检索 gateway 接口清单（窄返回，先筛后取）
    #[tool(name = "list_endpoints", description = "检索 gateway 的全部 HTTP 接口清单。支持按 tag、路径子串、HTTP 方法、关键词过滤；返回每条接口的方法、路径、所属 tag 与摘要。先用本工具缩小范围，再调 get_endpoint 获取单接口完整契约。")]
    pub async fn list_endpoints(
        &self,
        Parameters(params): Parameters<ListEndpointsParams>,
    ) -> Result<Json<serde_json::Value>, McpError> {
        // index.list(&EndpointFilter::from(params), params.limit)
        //   → { total, items: [EndpointSummary...] } 包装为 Json
        { ... }
    }

    /// 获取单接口完整契约（参数 / 请求体 / 响应 / 鉴权要求，schema 已展开）
    #[tool(name = "get_endpoint", description = "获取单个 gateway 接口的完整契约：路径参数、查询参数、请求体、各状态码响应（schema 均已递归展开）、鉴权要求。需要先知道接口的 method 与 path（用 list_endpoints 查询）。")]
    pub async fn get_endpoint(
        &self,
        Parameters(params): Parameters<GetEndpointParams>,
    ) -> Result<Json<serde_json::Value>, McpError> {
        // index.get_by_key(&params.method, &params.path)
        //   → 有：EndpointDetail（内部经 resolver 展开）→ Json
        //   → 无：返回结构化错误提示（含相近路径建议，见设计要点 5）
        { ... }
    }

    /// 按名称解析 component schema 并递归展开 $ref 字段树
    #[tool(name = "get_schema", description = "按名称获取 OpenAPI component schema，并递归展开其中全部 $ref 引用为自包含 JSON 树（循环引用与超出深度的位置保留 $ref 标注）。名称如 UserDTO / ChatAcceptResponse，不含前缀。")]
    pub async fn get_schema(
        &self,
        Parameters(params): Parameters<GetSchemaParams>,
    ) -> Result<Json<serde_json::Value>, McpError> {
        // resolver.by_name(&params.name)
        //   → 有：resolver.expand(schema, ExpandOptions { max_depth: min(depth, 10) }) → Json
        //   → 无：错误提示 + 名称相近建议（编辑距离，见设计要点 5）
        { ... }
    }

    /// 服务信息与接口统计（title / 版本 / 端点数 / tag 清单 / spec 时间戳）
    #[tool(name = "get_server_info", description = "获取 doc MCP 服务信息：spec 标题与版本、接口与 schema 总数、全部 tag 清单（含各 tag 端点数）、spec 文件更新时间。用于判断契约新旧与规划查询范围。")]
    pub async fn get_server_info(
        &self,
        Parameters(_params): Parameters<GetServerInfoParams>,
    ) -> Result<Json<ServerInfoResult>, McpError> {
        // 组装 ServerInfoResult（含 index.total() 与 tag 统计）
        { ... }
    }
}
```

---

## 调用关系

```
MCP 客户端（fac mcp add / Claude Desktop / Cursor）
  └─ rmcp StreamableHttpService（步骤 6 挂载到 /mcp）
       └─ DocMcpHandler（#[tool_router(server_handler)] 生成的 ServerHandler）
            ├─ list_endpoints  → EndpointIndex::list(EndpointFilter, limit)
            ├─ get_endpoint    → EndpointIndex::get_by_key → to_detail(&dyn SchemaResolverTrait)
            ├─ get_schema      → SchemaResolver::by_name → expand(ExpandOptions)
            └─ get_server_info → ServerMeta + index.total() + tag 统计
```

---

## 设计要点

1. **handler 是纯查询薄封装**：4 个工具函数体全部由步骤 3/4 的纯函数组成（过滤 → 定位 → 展开 → 序列化），不碰文件 / DB / 网络。一方面让 MCP 调用天然快（毫秒级内存查询），另一方面使工具逻辑可通过直接调用纯函数单测，无需起服务。

2. **工具名与 ADR-029 决策 3 完全一致**（`list_endpoints` / `get_endpoint` / `get_schema` / `get_server_info`），snake_case 对齐 semi-mcp 命名风格（`get_semi_document` 等）；描述文案面向 LLM 写作：说明「先用哪个、后调哪个」的调用链，并明确标注参数取值来源（如 tag 可从 get_server_info 获得），降低模型误用率。

3. **复用 rmcp 宏而非手写 ServerHandler**：`#[tool_router(server_handler)]` 自动生成 `get_info` / `list_tools` / `call_tool`，工具名 / 描述 / input_schema 全部从 `#[tool]` 属性与 DTO 的 `JsonSchema` 派生——与项目「一次编写」诉求同构：新增查询能力 = 加一个 `#[tool]` 方法，无需触碰协议层。rmcp 3.1.2 的 `server` / `macros` feature 已随 default 启用，本步无需新增依赖。

4. **输入参数全可选优先 + 显式默认值**：`list_endpoints` 全部条件可空（空 = 全量枚举，对应 semi-mcp `get_semi_document` 缺省返回列表的模式）；`limit` / `depth` 用 serde default 而非必填，避免 LLM 少传参数导致校验失败。

5. **「未找到」返回可操作提示而非裸错误**：`get_endpoint` 路径拼错 / `get_schema` 名称拼错时，返回结构化文本（候选列表：相似路径前缀 / 编辑距离相近的 schema 名，各取前 3~5 条），让模型能自我修正继续查询——对齐 ADR-009 的「失败映射 is_error=true 让模型自我修正」思想（此处为文档查询，以内容提示替代 is_error 更省 token）。

6. **输出经 `Json<T>` 返回 JSON 文本内容**：rmcp 的 `Json<T>` 包装将结果序列化为 JSON 并作为 `CallToolResult` 的 text content，客户端 / LLM 直接按 JSON 消费；`EndpointDetail` / 展开树均为 `serde_json::Value`，天然可序列化。

7. **rmcp 3.1.2 的导入路径以实际导出为准（review 修正）**：`Parameters` 在 `rmcp::handler::server::wrapper::Parameters`（`rmcp::tool` 模块只重导出 `ToolRoute` / `ToolRouter` 等，不含 `Json` / `Parameters`）；`Json` 在 crate 根 `rmcp::Json`；工具返回的错误类型是 `ErrorData`（`rmcp::ErrorData`，`rmcp::Error` 别名在 3.1.2 不存在）；`RoleServer` 在 crate 根（`serve_server` 是函数不是模块）。`#[tool]` / `#[tool_router]` 宏随 `rmcp_macros` 经 `use rmcp::{tool, tool_router}` 引入即可（default features 已含 `macros` / `server`）。

> 可选增强（步骤 7 设计要点 6 提及，本阶段可不做）：`ServerInfoResult` 增加 `x-auth` 覆盖统计
> （已标注鉴权的端点数 / 总数），辅助 MCP 客户端判断 spec 是否为最新 gateway 生成（旧 spec 无 x-auth）。
