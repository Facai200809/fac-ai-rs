//! 宽松 OpenAPI 数据模型（mcp_server 私有）。
//!
//! 设计要点（计划 21 步骤 2）：
//! - 全部字段 `Option` / `Default`，未知字段靠 serde 忽略——gen-doc 输出（utoipa 5.5 +
//!   serde_norway）含大量 `serde_json::Value` 字段，往返解析不可行，故自建宽松模型并记录理由；
//! - `SchemaValue` 因 OpenAPI 3.1 语法灵活（`$ref` 兄弟字段、`type` 可为数组、空对象 schema 等）
//!   手写判别（`loader.rs::SchemaValue::from_value`），不用 untagged 枚举（对空 map / 带未知键
//!   map 的歧义无法可靠判别）；
//! - `type: [integer, 'null']`（utoipa 对 `Option<i64>` 的输出形态）→ `SchemaPrimitive.type_names`。

use std::collections::HashMap;

use serde::Deserialize;

/// 解析后的完整 spec 文档（宽松模型：字段可缺省，未知字段忽略）
#[derive(Debug, Clone, Default)]
pub struct SpecDoc {
    /// OpenAPI 版本号（如 "3.1.0"，仅透传展示）
    pub openapi: String,
    /// 服务信息（title / version / description）
    pub info: Info,
    /// 平铺端点清单（按 paths 遍历展开，每条 = method + path + operation）
    pub endpoints: Vec<EndpointEntry>,
    /// components.schemas 名称 → schema 结构（键为裸名称，不含 `#/components/schemas/` 前缀）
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

/// Schema 的宽松表示（判别规则见 `loader.rs::SchemaValue::from_value`）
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

/// serde_yml::Value → serde_json::Value（递归转换；非字符串映射键转字符串兜底）。
///
/// 供 loader（enum / default 字段）与 schema_query（Raw 透传）共用。
pub(crate) fn yaml_to_json(v: &serde_yml::Value) -> serde_json::Value {
    match v {
        serde_yml::Value::Null => serde_json::Value::Null,
        serde_yml::Value::Bool(b) => serde_json::Value::Bool(*b),
        serde_yml::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                serde_json::Value::from(i)
            } else if let Some(u) = n.as_u64() {
                serde_json::Value::from(u)
            } else {
                serde_json::Value::from(n.as_f64())
            }
        }
        serde_yml::Value::String(s) => serde_json::Value::String(s.clone()),
        serde_yml::Value::Sequence(seq) => {
            serde_json::Value::Array(seq.iter().map(yaml_to_json).collect())
        }
        serde_yml::Value::Mapping(m) => {
            // 兼容层 Mapping 为 string-keyed（IndexMap<String, Value>）
            let map: serde_json::Map<String, serde_json::Value> = m
                .iter()
                .map(|(k, val)| (k.clone(), yaml_to_json(val)))
                .collect();
            serde_json::Value::Object(map)
        }
        serde_yml::Value::Tagged(t) => yaml_to_json(t.value()),
    }
}
