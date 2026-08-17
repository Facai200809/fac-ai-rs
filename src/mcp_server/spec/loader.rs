//! openapi.yaml 加载与宽松解析（mcp_server 私有）。
//!
//! 两阶段解析：先 `serde_yml::from_str::<serde_yml::Value>` 解析为 YAML 值，再由
//! [`SpecDoc::from_value`] 定向抽取 info / tags / paths / components.schemas——
//! 未知字段天然忽略、缺键取默认，容错 OpenAPI 3.1 的灵活语法（`type` 数组、
//! 空对象 schema、`additionalProperties` 布尔等）。
//!
//! 解析失败是启动期硬错误：openapi.yaml 缺失 / 损坏必须报错退出并提示先执行
//! `fac gen-doc`（ADR-029 负面后果缓解），不静默降级。

use anyhow::Context;
use std::collections::HashMap;

use crate::mcp_server::spec::model::{
    Info, Operation, Parameter, RequestBody, Response, SchemaArray, SchemaObject, SchemaPrimitive,
    SchemaValue, SpecDoc, Tag, yaml_to_json,
};

/// HTTP 方法键（OpenAPI paths 下 PathItem 的 operation 键）
const METHOD_KEYS: [&str; 8] = [
    "get", "post", "put", "delete", "patch", "head", "options", "trace",
];

/// 从文件加载并解析 openapi.yaml（serde_yml 两阶段：先 Value 后定向抽取）。
///
/// 失败场景均返回带提示的 anyhow 错误：
/// - 文件不存在 → "未找到 openapi.yaml，请先执行 `fac gen-doc` 生成接口文档"
/// - YAML 语法错误 / 结构不合法 → 报错提示确认由 gen-doc 生成
pub fn load_spec(path: &str) -> anyhow::Result<SpecDoc> {
    let content = std::fs::read_to_string(path).with_context(|| {
        format!("未找到 openapi.yaml（{path}），请先执行 `fac gen-doc` 生成接口文档")
    })?;

    let value: serde_yml::Value = serde_yml::from_str(&content).with_context(|| {
        format!(
            "openapi.yaml（{path}）解析失败：YAML 语法错误或结构不合法，请确认由 `fac gen-doc` 生成"
        )
    })?;

    Ok(SpecDoc::from_value(&value, path, file_modified_ms(path)))
}

/// 文件最后修改时间戳（ms；元数据读取失败按 0 处理）
fn file_modified_ms(path: &str) -> i64 {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .and_then(|t| {
            t.duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))
        })
        .unwrap_or(0)
}

impl SpecDoc {
    /// 从 serde_yml::Value 定向抽取模型：
    /// - info / tags / paths / components.schemas 按 key 定位（缺 key 用默认）
    /// - paths: 遍历 (path, item) → item 内 get/post/put/delete 等 → EndpointEntry
    /// - operation 抽取时一并读取 "x-auth"（扩展键）与 "security" 键（步骤 7 由
    ///   gateway gen-doc 写入，见 ADR-029 修订记录；缺省 None）
    /// - schemas: 每个 (name, schema_value) 经 SchemaValue::from_value 转换
    pub fn from_value(v: &serde_yml::Value, source_path: &str, mtime_ms: i64) -> SpecDoc {
        let map = v.as_mapping();
        SpecDoc {
            openapi: map
                .and_then(|m| m.get("openapi"))
                .and_then(|x| x.as_str())
                .unwrap_or_default()
                .to_string(),
            info: map
                .and_then(|m| m.get("info"))
                .map(parse_info)
                .unwrap_or_default(),
            endpoints: map
                .and_then(|m| m.get("paths"))
                .map(parse_paths)
                .unwrap_or_default(),
            schemas: map
                .and_then(|m| m.get("components"))
                .and_then(|c| c.as_mapping())
                .and_then(|cm| cm.get("schemas"))
                .map(parse_schemas)
                .unwrap_or_default(),
            tags: map
                .and_then(|m| m.get("tags"))
                .map(parse_tags)
                .unwrap_or_default(),
            source_path: source_path.to_string(),
            file_modified_ms: mtime_ms,
        }
    }
}

/// 解析 info 段（title / version / description，缺省空）
fn parse_info(v: &serde_yml::Value) -> Info {
    let m = v.as_mapping();
    Info {
        title: m
            .and_then(|m| m.get("title"))
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .to_string(),
        version: m
            .and_then(|m| m.get("version"))
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .to_string(),
        description: m
            .and_then(|m| m.get("description"))
            .and_then(|x| x.as_str())
            .map(|s| s.to_string()),
    }
}

/// 解析顶层 tags 清单
fn parse_tags(v: &serde_yml::Value) -> Vec<Tag> {
    v.as_sequence()
        .map(|seq| {
            seq.iter()
                .filter_map(|t| {
                    let m = t.as_mapping()?;
                    Some(Tag {
                        name: m.get("name")?.as_str()?.to_string(),
                        description: m
                            .get("description")
                            .and_then(|d| d.as_str())
                            .map(|s| s.to_string()),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// 解析 paths → 平铺端点清单（(method, path) 天然唯一）
fn parse_paths(v: &serde_yml::Value) -> Vec<crate::mcp_server::spec::model::EndpointEntry> {
    let mut out = Vec::new();
    let Some(mapping) = v.as_mapping() else {
        return out;
    };
    // 兼容层 Mapping 为 string-keyed，键直接是 &str
    for (path, item_v) in mapping {
        if path.is_empty() {
            continue;
        }
        let Some(item) = item_v.as_mapping() else {
            continue;
        };
        for method in METHOD_KEYS {
            if let Some(op_v) = item.get(method) {
                // 归属 tag = operation 的首个 tag（无 tag 时为空串）
                let tag = op_v
                    .as_mapping()
                    .and_then(|m| m.get("tags"))
                    .and_then(|t| t.as_sequence())
                    .and_then(|s| s.first())
                    .and_then(|x| x.as_str())
                    .unwrap_or_default()
                    .to_string();
                out.push(crate::mcp_server::spec::model::EndpointEntry {
                    method: method.to_uppercase(),
                    path: path.clone(),
                    tag,
                    operation: parse_operation(op_v),
                });
            }
        }
    }
    out
}

/// 解析单个 operation（宽松：缺键取默认）
fn parse_operation(v: &serde_yml::Value) -> Operation {
    let m = v.as_mapping();
    Operation {
        operation_id: str_opt(m, "operationId"),
        summary: str_opt(m, "summary"),
        description: str_opt(m, "description"),
        parameters: m
            .and_then(|m| m.get("parameters"))
            .map(parse_parameters)
            .unwrap_or_default(),
        request_body: m
            .and_then(|m| m.get("requestBody"))
            .map(parse_request_body),
        responses: m
            .and_then(|m| m.get("responses"))
            .map(parse_responses)
            .unwrap_or_default(),
        security: m
            .and_then(|m| m.get("security"))
            .map(parse_security),
        x_auth: str_opt(m, "x-auth"),
    }
}

/// 解析 parameters 清单
fn parse_parameters(v: &serde_yml::Value) -> Vec<Parameter> {
    v.as_sequence()
        .map(|seq| {
            seq.iter()
                .filter_map(|p| {
                    let m = p.as_mapping()?;
                    Some(Parameter {
                        name: m.get("name")?.as_str()?.to_string(),
                        location: m
                            .get("in")
                            .and_then(|x| x.as_str())
                            .unwrap_or_default()
                            .to_string(),
                        required: m
                            .get("required")
                            .and_then(|x| x.as_bool())
                            .unwrap_or(false),
                        description: str_opt(Some(m), "description"),
                        schema: m
                            .get("schema")
                            .map(SchemaValue::from_value),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// 解析 requestBody（required + content: content_type → schema）
fn parse_request_body(v: &serde_yml::Value) -> RequestBody {
    let m = v.as_mapping();
    RequestBody {
        required: m
            .and_then(|m| m.get("required"))
            .and_then(|x| x.as_bool())
            .unwrap_or(false),
        content: m
            .and_then(|m| m.get("content"))
            .map(parse_content)
            .unwrap_or_default(),
    }
}

/// 解析 responses（status → {description, content}）
fn parse_responses(v: &serde_yml::Value) -> HashMap<String, Response> {
    let mut out = HashMap::new();
    if let Some(mapping) = v.as_mapping() {
        for (status, resp_v) in mapping {
            if status.is_empty() {
                continue;
            }
            let m = resp_v.as_mapping();
            out.insert(
                status.clone(),
                Response {
                    description: str_opt(m, "description"),
                    content: m
                        .and_then(|m| m.get("content"))
                        .map(parse_content)
                        .unwrap_or_default(),
                },
            );
        }
    }
    out
}

/// 解析 content map：content_type → media type 对象 → 取其中的 schema
fn parse_content(v: &serde_yml::Value) -> Vec<(String, SchemaValue)> {
    v.as_mapping()
        .map(|m| {
            m.iter()
                .filter_map(|(ct, media_v)| {
                    let ct = ct.clone();
                    // OpenAPI content 值为 Media Type 对象（{schema, example, ...}），取 schema 键
                    let schema_v = media_v.as_mapping()?.get("schema")?;
                    Some((ct, SchemaValue::from_value(schema_v)))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// 解析 security 要求（[{bearer_jwt: []}]）
fn parse_security(v: &serde_yml::Value) -> Vec<HashMap<String, Vec<serde_json::Value>>> {
    v.as_sequence()
        .map(|seq| {
            seq.iter()
                .filter_map(|req| {
                    let m = req.as_mapping()?;
                    let mut map = HashMap::new();
                    for (name, scopes) in m {
                        let scopes = scopes
                            .as_sequence()
                            .map(|s| s.iter().map(yaml_to_json).collect())
                            .unwrap_or_default();
                        map.insert(name.clone(), scopes);
                    }
                    Some(map)
                })
                .collect()
        })
        .unwrap_or_default()
}

/// 解析 components.schemas（键为裸名称）
fn parse_schemas(v: &serde_yml::Value) -> HashMap<String, SchemaValue> {
    v.as_mapping()
        .map(|m| {
            m.iter()
                .filter_map(|(name, schema_v)| {
                    let name = name.clone();
                    Some((name, SchemaValue::from_value(schema_v)))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// 取映射中字符串字段
fn str_opt(m: Option<&serde_yml::Mapping>, key: &str) -> Option<String> {
    m.and_then(|m| m.get(key))
        .and_then(|x| x.as_str())
        .map(|s| s.to_string())
}

/// 取 schema 映射的 type 字段（字符串或字符串数组两种形态，OpenAPI 3.1）
fn type_names_of(m: &serde_yml::Mapping) -> Vec<String> {
    match m.get("type") {
        Some(serde_yml::Value::String(s)) => vec![s.clone()],
        Some(serde_yml::Value::Sequence(seq)) => seq
            .iter()
            .filter_map(|x| x.as_str().map(|s| s.to_string()))
            .collect(),
        _ => Vec::new(),
    }
}

impl SchemaValue {
    /// 手写判别逻辑（替代 untagged 反序列化，见计划 21 步骤 2 设计要点 2）：
    /// 1. map 含 "$ref" 字符串 → Ref
    /// 2. map 含 "type" 且为 "array"（或数组含 "array"）→ Array
    /// 3. map 含 "type" 为 object 类 / 含 "properties" / "additionalProperties" → Object
    /// 4. map 含 "type" 为 string|integer|number|boolean|null（或数组子集）→ Primitive
    /// 5. 空 map {} → Object 空（any 类型兜底）
    /// 6. 其余（oneOf/anyOf/allOf/未知）→ Raw(原值)
    pub fn from_value(v: &serde_yml::Value) -> SchemaValue {
        let Some(m) = v.as_mapping() else {
            return SchemaValue::Raw(v.clone());
        };

        // 1. $ref（兄弟字段忽略，如 description）
        if let Some(serde_yml::Value::String(r)) = m.get("$ref") {
            return SchemaValue::Ref(r.clone());
        }

        let type_names = type_names_of(m);

        // 2. array
        if type_names.iter().any(|t| t == "array") {
            return SchemaValue::Array(SchemaArray {
                description: str_opt(Some(m), "description"),
                items: m
                    .get("items")
                    .map(|iv| Box::new(SchemaValue::from_value(iv))),
            });
        }

        // 3. object（type: object / 含 properties / 含 additionalProperties / 空 map 兜底）
        if type_names.iter().any(|t| t == "object")
            || m.contains_key("properties")
            || m.contains_key("additionalProperties")
            || m.is_empty()
        {
            let properties = m
                .get("properties")
                .and_then(|p| p.as_mapping())
                .map(|props| {
                    props
                        .iter()
                        .map(|(k, pv)| (k.clone(), SchemaValue::from_value(pv)))
                        .collect()
                })
                .unwrap_or_default();
            let required = m
                .get("required")
                .and_then(|r| r.as_sequence())
                .map(|seq| {
                    seq.iter()
                        .filter_map(|x| x.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            return SchemaValue::Object(SchemaObject {
                description: str_opt(Some(m), "description"),
                properties,
                required,
                additional_properties: m.get("additionalProperties").cloned(),
            });
        }

        // 4. primitive（string|integer|number|boolean|null，type 可为数组子集）
        if type_names
            .iter()
            .any(|t| matches!(t.as_str(), "string" | "integer" | "number" | "boolean" | "null"))
        {
            return SchemaValue::Primitive(SchemaPrimitive {
                description: str_opt(Some(m), "description"),
                type_names,
                format: str_opt(Some(m), "format"),
                enum_values: m
                    .get("enum")
                    .and_then(|e| e.as_sequence())
                    .map(|seq| seq.iter().map(yaml_to_json).collect()),
                default: m.get("default").map(yaml_to_json),
            });
        }

        // 5. 其余（oneOf/anyOf/allOf/组合/未知 type）→ 原样保留
        SchemaValue::Raw(v.clone())
    }
}
