# 步骤 2：宽松 OpenAPI 解析模型与加载器

> 文件：`src/mcp_server/spec/mod.rs`（新增）、`src/mcp_server/spec/model.rs`（新增）、`src/mcp_server/spec/loader.rs`（新增）、`src/test/unit/mcp_doc/mod.rs` + `spec_parse.rs`（新增）
> 依赖：[步骤 1](./01-config-cli-skeleton.md)（模块骨架）

---

## 目标

把 openapi.yaml 解析为 `mcp_server` 自有的**宽松 OpenAPI 数据模型**（`SpecDoc`），容错任意未知字段与 OpenAPI 3.1 的灵活语法（`type` 数组、空对象 schema、`additionalProperties` 布尔等），为步骤 3/4 的查询提供内存结构。文件缺失或解析失败时给出明确报错并提示先执行 `fac gen-doc`。

---

## 模块结构

```
src/mcp_server/spec/
├── mod.rs              ← pub mod model; pub mod loader; pub use 关键类型
├── model.rs            ← 宽松数据模型：Info / PathEntry / Operation / Parameter / SchemaValue…
└── loader.rs           ← 读文件 → serde_yml 解析 → SpecDoc（+ 解析错误提示）
src/test/unit/mcp_doc/
├── mod.rs              ← pub mod spec_parse;（后续步骤追加 endpoint_query / schema_expand）
└── spec_parse.rs       ← 解析容错单测（真实 gen-doc 片段 + 边界用例）
```

---

## 核心定义

### model.rs：宽松数据模型

> 设计要点：**全部字段 Option / Default**，未知字段靠 serde 忽略；`SchemaValue` 因 OpenAPI 3.1 语法灵活（`$ref` 兄弟字段、`type` 可为数组、空对象 schema 等）**手写 `Deserialize`**，不用 untagged 枚举（后者对空 map / 带未知键 map 的歧义无法可靠判别，见设计要点 2）。

```rust
use serde::Deserialize;
use std::collections::HashMap;

/// 解析后的完整 spec 文档（宽松模型：字段可缺省，未知字段忽略）
#[derive(Debug, Clone, Default)]
pub struct SpecDoc {
    /// OpenAPI 版本号（如 "3.1.0"，仅透传展示）
    pub openapi: String,
    /// 服务信息（title / version / description）
    pub info: Info,
    /// 平铺端点清单（按 paths 遍历展开，每条 = method + path + operation）
    pub endpoints: Vec<EndpointEntry>,
    /// components.schemas 名称 → schema 结构
    pub schemas: HashMap<String, SchemaValue>,
    /// 顶层 tags（name → 描述），供 list_endpoints 的 tag 过滤提示
    pub tags: Vec<Tag>,
    /// 生成来源文件路径（get_server_info 展示用）
    pub source_path: String,
    /// 文件最后修改时间戳（ms，客户端判断 spec 新旧，ADR-029 负面后果缓解）
    pub file_modified_ms: i64,
}

/// OpenAPI info 段
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Info {
    pub title: String,
    pub version: String,
    pub description: Option<String>,
}

/// 顶层 tag
#[derive(Debug, Clone, Deserialize)]
pub struct Tag {
    pub name: String,
    pub description: Option<String>,
}

/// 平铺后的单个端点（(method, path) 唯一标识，供 get_endpoint 定位）
#[derive(Debug, Clone)]
pub struct EndpointEntry {
    /// HTTP 方法（GET / POST / PUT / DELETE）
    pub method: String,
    /// 完整路径（含 namespace 前缀，如 "/message/create"）
    pub path: String,
    /// 归属 tag（首个 tag；无 tag 时为空串）
    pub tag: String,
    /// OpenAPI operation
    pub operation: Operation,
}

/// Operation（宽松：全部 Option）
#[derive(Debug, Clone, Default)]
pub struct Operation {
    pub operation_id: Option<String>,
    pub summary: Option<String>,
    pub description: Option<String>,
    pub parameters: Vec<Parameter>,
    pub request_body: Option<RequestBody>,
    /// status code 字符串 → 响应定义（含 "200" / "422" / "500" / "default" 等）
    pub responses: HashMap<String, Response>,
    /// security 要求（如 [{bearer_jwt: []}]；步骤 7 读取/增强）
    pub security: Option<Vec<HashMap<String, Vec<serde_json::Value>>>>,
    /// 鉴权要求（步骤 7：gateway 附加的 x-auth 扩展；public|jwt|admin|super_admin）
    pub x_auth: Option<String>,
}

/// 参数定义
#[derive(Debug, Clone, Default)]
pub struct Parameter {
    pub name: String,
    /// 位置：path / query / header / cookie
    pub location: String,
    pub required: bool,
    pub description: Option<String>,
    pub schema: Option<SchemaValue>,
}

/// 请求体
#[derive(Debug, Clone, Default)]
pub struct RequestBody {
    pub required: bool,
    /// content_type → schema（如 "application/json"）
    pub content: Vec<(String, SchemaValue)>,
}

/// 响应
#[derive(Debug, Clone, Default)]
pub struct Response {
    pub description: Option<String>,
    /// content_type → schema
    pub content: Vec<(String, SchemaValue)>,
}

/// Schema 的宽松表示（手写 Deserialize，判别规则见 loader/impl 内注释）
#[derive(Debug, Clone)]
pub enum SchemaValue {
    /// {$ref: "#/components/schemas/XXX"}
    Ref(String),
    /// object（type: object / 含 properties / 空对象 {}）
    Object(SchemaObject),
    /// array（type: array）
    Array(SchemaArray),
    /// 基本类型（type: string|integer|number|boolean|null，可带 format/enum）
    Primitive(SchemaPrimitive),
    /// 其他未识别结构（oneOf/anyOf/allOf/组合/未知 type）——原样保留原始 YAML 值
    Raw(serde_yml::Value),
}

/// object schema
#[derive(Debug, Clone, Default)]
pub struct SchemaObject {
    pub description: Option<String>,
    pub properties: Vec<(String, SchemaValue)>,
    pub required: Vec<String>,
    /// additionalProperties：true / false / schema（宽松：原样保留）
    pub additional_properties: Option<serde_yml::Value>,
}

/// array schema
#[derive(Debug, Clone, Default)]
pub struct SchemaArray {
    pub description: Option<String>,
    pub items: Option<Box<SchemaValue>>,
}

/// 基本类型 schema（type 可为字符串或数组，如 [integer, 'null']）
#[derive(Debug, Clone, Default)]
pub struct SchemaPrimitive {
    pub description: Option<String>,
    pub type_names: Vec<String>,
    pub format: Option<String>,
    pub enum_values: Option<Vec<serde_json::Value>>,
    pub default: Option<serde_json::Value>,
}
```

### loader.rs

```rust
use anyhow::Context;
use crate::mcp_server::spec::model::SpecDoc;

/// 从文件加载并解析 openapi.yaml（serde_yml 两阶段：先 Value 后定向抽取）。
///
/// 失败场景均返回带提示的 anyhow 错误：
/// - 文件不存在 → "未找到 openapi.yaml，请先执行 `fac gen-doc` 生成接口文档"
/// - YAML 语法错误 / 结构不合法 → 定位到具体行（如可能）
pub fn load_spec(path: &str) -> anyhow::Result<SpecDoc> {
    // 1. 读文件（不存在 → 报错提示 fac gen-doc）
    // 2. serde_yml::from_str::<serde_yml::Value> 解析为 Value
    // 3. SpecDoc::from_value(&value, path, mtime) 定向抽取
    { ... }
}

impl SpecDoc {
    /// 从 serde_yml::Value 定向抽取模型：
    /// - info / tags / paths / components.schemas 按 key 定位（缺 key 用默认）
    /// - paths: 遍历 (path, item) → item 内 get/post/put/delete → EndpointEntry
    /// - operation 抽取时一并读取 "x-auth"（扩展键）与 "security" 键（步骤 7 由
    ///   gateway gen-doc 写入，见 ADR-029 修订记录；缺省 None）
    /// - schemas: 每个 (name, schema_value) 经 SchemaValue::from_value 转换
    pub fn from_value(v: &serde_yml::Value, source_path: &str, mtime_ms: i64) -> SpecDoc { { ... } }
}

impl SchemaValue {
    /// 手写判别逻辑（替代 untagged 反序列化，见设计要点 2）：
    /// 1. map 含 "$ref" 字符串 → Ref
    /// 2. map 含 "type" 且为 "array"（或数组含 "array"）→ Array
    /// 3. map 含 "type" 为 object 类 / 含 "properties" / "additionalProperties" → Object
    /// 4. map 含 "type" 为 string|integer|number|boolean|null（或数组子集）→ Primitive
    /// 5. 空 map {} → Object 空（any 类型兜底）
    /// 6. 其余（oneOf/anyOf/allOf/未知）→ Raw(原值)
    pub fn from_value(v: &serde_yml::Value) -> SchemaValue { { ... } }
}
```

### spec/mod.rs

```rust
//! openapi.yaml 的宽松解析与查询模型（mcp_server 私有，不进入 shared）。

pub mod loader;
pub mod model;

pub use loader::load_spec;
pub use model::{EndpointEntry, Operation, SchemaValue, SpecDoc};
```

---

## 调用关系

```
mcp_server::run (步骤 6 装配)
  └─ spec::loader::load_spec(openapi_path)
       ├─ std::fs::read_to_string            ← 缺失 → anyhow 报错（提示 fac gen-doc）
       ├─ serde_yml::from_str::<Value>       ← YAML 语法错误 → 报错
       └─ SpecDoc::from_value(&value, …)     ← 定向抽取 info/paths/components/tags
            └─ SchemaValue::from_value       ← $ref/object/array/primitive/raw 判别
```

---

## 设计要点

1. **为什么不用 `utoipa::openapi::OpenApi` 直接反序列化（关键可行性结论）**：gen-doc 输出的 spec 由 `OpenApi::to_yaml()`（serde_norway）生成，`OpenApi` 也实现了 `Deserialize`，直觉上可直接回读。但实测（utopa 5.5.0 + serde_yml 0.0.13 / serde_json 1.0）**往返解析失败**：`shared/schema` 中大量 `serde_json::Value` 字段（如 agui.rs 的 `payload` / `snapshot` / `args`）经 utoipa 序列化为**空对象 schema `{}`**，而 utoipa 的 `Object.schema_type` 是非 Option 字段（"any value" 时序列化跳过、反序列化却必填）——序列化 / 反序列化不对称，任何 serde 后端都无法回读。因此**必须自建宽松模型**，这也是 coding-rule §8「社区方案不满足约束时自实现需记录理由」的案例：`openapiv3` 仅支持 3.0、`paperclip` 已停滞，均不满足 3.1 全量语法。

2. **`SchemaValue` 为何手写 `Deserialize` 判别而非 untagged 枚举**：untagged 枚举按声明顺序尝试各变体，而我们的 `Object` 全字段可缺省——`{$ref: ...}` 会先命中 `Object`（未知键被忽略、空字段取默认）导致 Ref 永远匹配不上；空 map `{}` 在 untagged 下若 Object 可匹配则一切皆 Object。手写判别按「`$ref` → `type` 值 → 结构键（properties）→ 空 map → 兜底 Raw」的确定性顺序分流，行为可预期、可单测。

3. **`type` 字段按「字符串或字符串数组」处理**：OpenAPI 3.1 允许 `type: [integer, 'null']` 表达可空类型（utoipa 对 `Option<i64>` 即输出此形态，已在实测 spec 中观察到）；`SchemaPrimitive.type_names: Vec<String>` 兼容两种形态，展开 / 展示时按逗号拼接。

4. **`Raw(serde_yml::Value)` 兜底避免信息丢失**：`oneOf` / `anyOf` / `allOf` / 未知扩展字段等不进入查询主路径的结构原样保留，`get_schema` 展开时可直接透传原始 YAML/JSON 值，保证「契约完整展示」而非「模型装不下的丢字段」。

5. **两阶段解析（Value → 定向抽取）替代纯 derive**：Info / Tag 等简单结构可用 derive，但 Operation / Parameter / Response 的 utoipa 输出键名多样（`operationId` / `requestBody` / `in` / `schema`）且部分字段形态不定（`additionalProperties` 布尔或对象），统一从 `serde_yml::Value` 定向抽取（缺键取默认）比逐结构写 `#[serde(rename)]` + 自定义反序列化更省代码且天然容错。

6. **`endpoints` 平铺为 `Vec<EndpointEntry>` 而非嵌套 map**：查询主路径（步骤 3/4）按「方法 + 路径 + 关键词」检索，平铺结构免去逐层遍历；`(method, path)` 天然唯一（OpenAPI paths 下同路径不同方法即不同条目），作为 `get_endpoint` 的定位键。

7. **解析失败是启动期硬错误**：openapi.yaml 缺失 / 损坏必须让服务直接退出并给出可执行提示（先 `fac gen-doc`），不能静默降级——否则 MCP 客户端拿到空 / 残缺契约比连不上更危险（ADR-029 负面后果缓解）。
