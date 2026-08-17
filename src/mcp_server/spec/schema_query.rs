//! component schema 按名解析与 `$ref` 递归展开（mcp_server 私有）。
//!
//! 提供 [`SchemaResolver`]（get_schema 工具与 EndpointDetail 生成共用）与
//! [`SchemaResolverTrait`]（index.rs 依赖注入用，避免 index → schema_query 反向耦合）。
//!
//! 对循环引用与深度失控做确定性保护（计划 21 步骤 4 设计要点 3/4）：
//! - 循环引用 → 输出 `{"$ref": ..., "note": "circular"}` 停止下钻
//! - 深度达到 max_depth → 保留 `{"$ref": ...}` 不再展开（客户端可二次 get_schema 下钻）
//! - 缺失的 $ref → 输出 `{"$ref": ..., "note": "missing"}`（文档查询不因部分缺失中断）

use std::collections::HashMap;

use serde_json::json;

use crate::mcp_server::spec::model::{SchemaValue, SpecDoc, yaml_to_json};

/// `$ref` 解析器：按名称取 schema 并递归展开。
///
/// 由 SpecDoc 构建（只读），供 get_schema 工具与 EndpointDetail 生成共用。
#[derive(Debug, Clone)]
pub struct SchemaResolver {
    /// component schemas（键为裸名称，不含 `#/components/schemas/` 前缀）
    schemas: HashMap<String, SchemaValue>,
}

/// 展开控制参数
#[derive(Debug, Clone, Copy)]
pub struct ExpandOptions {
    /// 最大递归深度（默认 5，上限 10；超出深度处保留 $ref 原样）
    pub max_depth: usize,
}

impl Default for ExpandOptions {
    fn default() -> Self {
        Self { max_depth: 5 }
    }
}

impl SchemaResolver {
    /// 从 SpecDoc.components.schemas 构建（键为裸名称，由 loader 保证已去前缀）
    pub fn new(spec: &SpecDoc) -> Self {
        Self {
            schemas: spec.schemas.clone(),
        }
    }

    /// 按名称解析 schema（名称大小写不敏感，兼容完整 ref 路径与裸名称）；不存在返回 None
    pub fn by_name(&self, name: &str) -> Option<&SchemaValue> {
        let bare = normalize_ref(name);
        self.schemas
            .get(&bare)
            .or_else(|| {
                self.schemas
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(&bare))
                    .map(|(_, v)| v)
            })
    }

    /// 全部 schema 名称（handler 的相似名称建议用）
    pub(crate) fn all_names(&self) -> Vec<String> {
        self.schemas.keys().cloned().collect()
    }

    /// 递归展开为自包含 JSON 树（核心入口）
    ///
    /// - `$ref` → 查表 → 以展开结果替换；**循环引用**：当前展开栈中已出现的
    ///   schema 名称不再下钻，输出 `{"$ref": "#/components/schemas/XXX", "note": "circular"}`
    ///   标注
    /// - 深度达到 max_depth → 保留 `{"$ref": "..."}` 不再展开
    /// - 缺失的 $ref → 输出 `{"$ref": "...", "note": "missing"}`
    /// - Object / Array / Primitive / Raw 各形态递归映射为 serde_json::Value
    pub fn expand(&self, value: &SchemaValue, opts: ExpandOptions) -> serde_json::Value {
        self.expand_inner(value, opts, 0, &mut Vec::new())
    }

    /// 供 index.rs 使用的 trait 化视图（避免 index → schema_query 反向耦合）
    pub fn as_resolver(&self) -> &dyn SchemaResolverTrait {
        self
    }

    /// 内部递归实现：depth = 已展开的 $ref 层级数；stack = 当前展开栈（循环检测）
    fn expand_inner(
        &self,
        value: &SchemaValue,
        opts: ExpandOptions,
        depth: usize,
        stack: &mut Vec<String>,
    ) -> serde_json::Value {
        match value {
            SchemaValue::Ref(r) => {
                let name = normalize_ref(r);
                // 循环引用：当前展开栈已出现同名 schema → 标注并停止下钻
                if stack.contains(&name) {
                    return json!({ "$ref": r, "note": "circular" });
                }
                // 深度上限：达到 max_depth 不再展开，保留 $ref 供客户端二次下钻
                if depth >= opts.max_depth {
                    return json!({ "$ref": r });
                }
                match self.schemas.get(&name) {
                    Some(target) => {
                        stack.push(name);
                        let out = self.expand_inner(target, opts, depth + 1, stack);
                        stack.pop();
                        out
                    }
                    None => json!({ "$ref": r, "note": "missing" }),
                }
            }
            SchemaValue::Object(o) => {
                let mut map = serde_json::Map::new();
                map.insert("type".to_string(), json!("object"));
                if let Some(d) = &o.description {
                    map.insert("description".to_string(), json!(d));
                }
                if !o.properties.is_empty() {
                    let props: serde_json::Map<String, serde_json::Value> = o
                        .properties
                        .iter()
                        .map(|(k, sv)| {
                            (k.clone(), self.expand_inner(sv, opts, depth, stack))
                        })
                        .collect();
                    map.insert("properties".to_string(), json!(props));
                }
                if !o.required.is_empty() {
                    map.insert("required".to_string(), json!(o.required));
                }
                if let Some(ap) = &o.additional_properties {
                    map.insert("additionalProperties".to_string(), yaml_to_json(ap));
                }
                serde_json::Value::Object(map)
            }
            SchemaValue::Array(a) => {
                let mut map = serde_json::Map::new();
                map.insert("type".to_string(), json!("array"));
                if let Some(d) = &a.description {
                    map.insert("description".to_string(), json!(d));
                }
                if let Some(items) = &a.items {
                    map.insert(
                        "items".to_string(),
                        self.expand_inner(items, opts, depth, stack),
                    );
                }
                serde_json::Value::Object(map)
            }
            SchemaValue::Primitive(_) => schema_to_json(value),
            SchemaValue::Raw(r) => yaml_to_json(r),
        }
    }
}

/// 展开接口（index.rs 的 EndpointDetail 生成依赖此 trait，而非具体类型）
pub trait SchemaResolverTrait {
    /// 展开单个 schema 值（默认选项）
    fn expand_default(&self, v: &SchemaValue) -> serde_json::Value;
    /// 判断名称是否存在于组件表中（缺失 ref 时输出提示）
    fn contains(&self, name: &str) -> bool;
}

impl SchemaResolverTrait for SchemaResolver {
    fn expand_default(&self, v: &SchemaValue) -> serde_json::Value {
        self.expand(v, ExpandOptions::default())
    }

    fn contains(&self, name: &str) -> bool {
        self.by_name(name).is_some()
    }
}

/// SchemaValue → JSON（不含展开，纯结构映射，供 Raw 透传与展示）
pub fn schema_to_json(v: &SchemaValue) -> serde_json::Value {
    match v {
        SchemaValue::Ref(r) => json!({ "$ref": r }),
        SchemaValue::Object(o) => {
            let mut map = serde_json::Map::new();
            map.insert("type".to_string(), json!("object"));
            if let Some(d) = &o.description {
                map.insert("description".to_string(), json!(d));
            }
            if !o.properties.is_empty() {
                let props: serde_json::Map<String, serde_json::Value> = o
                    .properties
                    .iter()
                    .map(|(k, sv)| (k.clone(), schema_to_json(sv)))
                    .collect();
                map.insert("properties".to_string(), json!(props));
            }
            if !o.required.is_empty() {
                map.insert("required".to_string(), json!(o.required));
            }
            if let Some(ap) = &o.additional_properties {
                map.insert("additionalProperties".to_string(), yaml_to_json(ap));
            }
            serde_json::Value::Object(map)
        }
        SchemaValue::Array(a) => {
            let mut map = serde_json::Map::new();
            map.insert("type".to_string(), json!("array"));
            if let Some(d) = &a.description {
                map.insert("description".to_string(), json!(d));
            }
            if let Some(items) = &a.items {
                map.insert("items".to_string(), schema_to_json(items));
            }
            serde_json::Value::Object(map)
        }
        SchemaValue::Primitive(p) => {
            let mut map = serde_json::Map::new();
            let t = if p.type_names.len() == 1 {
                json!(p.type_names[0].clone())
            } else {
                json!(p.type_names)
            };
            map.insert("type".to_string(), t);
            if let Some(d) = &p.description {
                map.insert("description".to_string(), json!(d));
            }
            if let Some(f) = &p.format {
                map.insert("format".to_string(), json!(f));
            }
            if let Some(e) = &p.enum_values {
                map.insert("enum".to_string(), json!(e));
            }
            if let Some(d) = &p.default {
                map.insert("default".to_string(), json!(d));
            }
            serde_json::Value::Object(map)
        }
        SchemaValue::Raw(r) => yaml_to_json(r),
    }
}

/// $ref 值归一化：`#/components/schemas/XXX` → 裸名称 `XXX`；裸名称原样返回
fn normalize_ref(r: &str) -> String {
    r.strip_prefix("#/components/schemas/")
        .unwrap_or(r)
        .to_string()
}
