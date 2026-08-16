# 步骤 3：端点查询索引（list_endpoints / get_endpoint 检索）

> 文件：`src/mcp_server/spec/index.rs`（新增）、`src/test/unit/mcp_doc/endpoint_query.rs`（新增）
> 依赖：[步骤 2](./02-spec-model.md)（SpecDoc 模型）

---

## 目标

基于步骤 2 的 `SpecDoc` 构建只读内存查询索引，实现 `list_endpoints`（按 tag / 路径子串 / 方法 / 关键词检索端点清单）与 `get_endpoint`（按 method + path 定位单端点完整契约）两个查询函数，全部为纯函数（不碰 IO / 网络），供步骤 5 的 MCP 工具直接调用。

---

## 模块结构

```
src/mcp_server/spec/
└── index.rs             ← EndpointIndex（构建 + list + get_by_key）+ 过滤/排序纯函数
src/test/unit/mcp_doc/
├── mod.rs               ← +pub mod endpoint_query;
└── endpoint_query.rs    ← 检索 / 定位 / 边界单测
```

---

## 核心定义

```rust
use crate::mcp_server::spec::model::{EndpointEntry, Operation, SchemaValue, SpecDoc};

/// 端点查询索引（不可变；构建后由 Arc 共享给所有 MCP 请求）
#[derive(Debug, Clone)]
pub struct EndpointIndex {
    /// 全部端点（按 path 字典序 + method 排序，保证输出稳定）
    endpoints: Vec<EndpointEntry>,
    /// path → (method → 索引位置)，O(1) 定位 get_endpoint
    by_key: std::collections::HashMap<String, std::collections::HashMap<String, usize>>,
}

/// list_endpoints 的过滤条件（全可选；空条件 = 全量）
#[derive(Debug, Clone, Default)]
pub struct EndpointFilter {
    /// 精确匹配 tag（空 = 不限）
    pub tag: Option<String>,
    /// 路径子串匹配（大小写不敏感）
    pub path: Option<String>,
    /// 精确匹配方法（GET/POST/PUT/DELETE，大小写不敏感）
    pub method: Option<String>,
    /// 关键词：匹配 operation_id / summary / description（大小写不敏感）
    pub keyword: Option<String>,
}

/// list_endpoints 单条结果（窄返回，控制 token 成本）
#[derive(Debug, Clone, serde::Serialize)]
pub struct EndpointSummary {
    pub method: String,
    pub path: String,
    pub tag: String,
    pub operation_id: Option<String>,
    pub summary: Option<String>,
    /// 鉴权要求（来源见步骤 7：spec 的 x-auth 扩展；缺省 None）
    pub auth: Option<String>,
}

impl EndpointIndex {
    /// 从 SpecDoc 构建索引（排序 + 建立 by_key 定位表）
    pub fn build(spec: &SpecDoc) -> Self { { ... } }

    /// list_endpoints：按过滤条件检索，返回 (total, 截断后的清单)
    ///
    /// - 同时满足全部给定条件（AND 语义）
    /// - 结果按 path 字典序 + method 排序
    /// - limit 截断（默认 50，最大 200；超出时 total 反映全量，便于客户端继续缩小范围）
    pub fn list(&self, filter: &EndpointFilter, limit: usize) -> (usize, Vec<EndpointSummary>) { { ... } }

    /// get_endpoint：按 (method, path) 精确定位（大小写不敏感）
    ///
    /// 找不到返回 None（工具层据此提示「未找到，可先用 list_endpoints 确认路径/方法」）
    pub fn get_by_key(&self, method: &str, path: &str) -> Option<&EndpointEntry> { { ... } }

    /// 端点总数（get_server_info 统计用）
    pub fn total(&self) -> usize { { ... } }
}

/// 单端点完整契约（get_endpoint 输出；schema 引用已就地展开为树，见步骤 4）
#[derive(Debug, Clone, serde::Serialize)]
pub struct EndpointDetail {
    pub method: String,
    pub path: String,
    pub tag: String,
    pub operation_id: Option<String>,
    pub summary: Option<String>,
    pub description: Option<String>,
    /// 参数（path/query/header/cookie；schema 展开后内联）
    pub parameters: Vec<serde_json::Value>,
    /// 请求体（content_type → 展开后 schema；无请求体为 None）
    pub request_body: Option<serde_json::Value>,
    /// 响应（status → {description, schema}；含 422/500 等框架响应）
    pub responses: Vec<serde_json::Value>,
    /// 鉴权要求：public / jwt / admin / super_admin（来源见步骤 7：spec 的 x-auth 扩展）
    pub auth: Option<String>,
}
```

> `EndpointDetail` 由步骤 4 的 `schema_query` 协作生成：`Operation → EndpointDetail` 的转换函数放 `index.rs`（`pub(crate) fn to_detail(entry, expand) -> EndpointDetail`），`$ref` 展开注入 `&dyn SchemaResolver`（步骤 4 定义），避免循环依赖。

---

## 调用关系

```
MCP 工具（步骤 5 handler）
  ├─ list_endpoints(params)
  │    └─ index.list(&filter, limit)
  │         ├─ 过滤：tag 精确 / path 子串 / method 精确 / keyword 模糊（AND）
  │         └─ 排序 + limit 截断 → (total, Vec<EndpointSummary>)
  └─ get_endpoint(method, path)
       └─ index.get_by_key(method, path)
            └─ index::to_detail(entry, &schema_query::Resolver) → EndpointDetail
                 ├─ parameters[].schema → $ref 递归展开
                 ├─ request_body.content[].schema → 展开
                 └─ responses[].schema → 展开
```

---

## 设计要点

1. **索引只读 + 全量驻内存**：spec 解析一次后不可变，`EndpointIndex` 由 `Arc` 共享给所有并发 MCP 请求（rmcp handler 每请求 clone）。接口变更 = 重启重载，与「不做热更」的 ADR-029 决策一致，无需任何锁 / 缓存失效逻辑。

2. **`by_key` 双层 map 定位端点**：`get_endpoint` 需精确 O(1) 定位；嵌套 map（path → method → 索引）避免每次全表线性扫描。method / path 均做大小写归一（OpenAPI 规范路径大小写敏感，但 MCP 工具输入来自 LLM，宽容匹配降低误调用）。

3. **AND 语义 + 窄返回**：多条件同时满足（filter 全为空则全量），返回仅含 method/path/tag/operation_id/summary/auth 的窄清单——对齐 semi-mcp「返回恰好够用」思想与 ADR-029 决策 3（token 成本可控）。完整契约只在 `get_endpoint` 单端点查询时返回。

4. **`limit` 截断 + `total` 分离**：`total` 恒为过滤后全量数，客户端据此判断是否需缩小范围（如按 tag 先筛）。默认 50 / 上限 200 防一次返回过大刷爆上下文。

5. **`(method, path)` 作为唯一标识而非 operationId**：namespace 框架生成的端点**没有 operationId**（仅 /chat、/media 存根有），且 OpenAPI 不保证 operationId 全局唯一；`(method, path)` 在 paths 结构内天然唯一，是全量端点都可用的稳定定位键。`operation_id` 仅在 list 摘要中作辅助展示。

6. **`EndpointDetail` 序列化用 `serde_json::Value` 树而非强类型 DTO**：展开后的 schema 是任意嵌套的 `SchemaValue`，直接转 `serde_json::Value`（`SchemaValue::to_json`，步骤 4 定义）既能内联展示又免去为每种 schema 形态声明 DTO；输出即「可读的接口契约 JSON」，客户端 / LLM 无需二次解析。
