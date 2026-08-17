//! 端点查询索引（mcp_server 私有）——list_endpoints / get_endpoint 检索。
//!
//! 索引只读 + 全量驻内存：spec 解析一次后不可变，由 `Arc` 共享给所有并发 MCP 请求；
//! 接口变更 = 重启重载（ADR-029，不做热更），无需任何锁 / 缓存失效逻辑。

use std::collections::HashMap;

use crate::mcp_server::spec::model::{EndpointEntry, Operation, SpecDoc};
use crate::mcp_server::spec::schema_query::SchemaResolverTrait;

/// 端点查询索引（不可变；构建后由 Arc 共享给所有 MCP 请求）
#[derive(Debug, Clone)]
pub struct EndpointIndex {
    /// 全部端点（按 path 字典序 + method 排序，保证输出稳定）
    endpoints: Vec<EndpointEntry>,
    /// path(小写) → (method(小写) → 索引位置)，O(1) 定位 get_endpoint
    by_key: HashMap<String, HashMap<String, usize>>,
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
    /// 鉴权要求（来源见计划 21 步骤 7：spec 的 x-auth 扩展；缺省 None）
    pub auth: Option<String>,
}

/// 单端点完整契约（get_endpoint 输出；schema 引用已就地展开为树，见 schema_query）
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
    /// 鉴权要求：public / jwt / admin / super_admin（来源见计划 21 步骤 7：spec 的 x-auth 扩展）
    pub auth: Option<String>,
}

impl EndpointIndex {
    /// 从 SpecDoc 构建索引（排序 + 建立 by_key 定位表）
    pub fn build(spec: &SpecDoc) -> Self {
        let mut endpoints = spec.endpoints.clone();
        endpoints.sort_by(|a, b| a.path.cmp(&b.path).then(a.method.cmp(&b.method)));

        let mut by_key: HashMap<String, HashMap<String, usize>> = HashMap::new();
        for (i, e) in endpoints.iter().enumerate() {
            by_key
                .entry(e.path.to_lowercase())
                .or_default()
                .insert(e.method.to_lowercase(), i);
        }

        EndpointIndex { endpoints, by_key }
    }

    /// list_endpoints：按过滤条件检索，返回 (total, 截断后的清单)
    ///
    /// - 同时满足全部给定条件（AND 语义）
    /// - 结果按 path 字典序 + method 排序（构建时已排序，过滤保序）
    /// - limit 截断（默认 50，最大 200；超出时 total 反映全量，便于客户端继续缩小范围）
    pub fn list(&self, filter: &EndpointFilter, limit: usize) -> (usize, Vec<EndpointSummary>) {
        let matched: Vec<&EndpointEntry> = self
            .endpoints
            .iter()
            .filter(|e| filter.matches(e))
            .collect();
        let total = matched.len();
        let items = matched
            .into_iter()
            .take(limit)
            .map(|e| EndpointSummary {
                method: e.method.clone(),
                path: e.path.clone(),
                tag: e.tag.clone(),
                operation_id: e.operation.operation_id.clone(),
                summary: e.operation.summary.clone(),
                auth: derive_auth(&e.operation),
            })
            .collect();
        (total, items)
    }

    /// get_endpoint：按 (method, path) 精确定位（大小写不敏感）
    ///
    /// 找不到返回 None（工具层据此提示「未找到，可先用 list_endpoints 确认路径/方法」）
    pub fn get_by_key(&self, method: &str, path: &str) -> Option<&EndpointEntry> {
        self.by_key
            .get(&path.to_lowercase())?
            .get(&method.to_lowercase())
            .map(|&i| &self.endpoints[i])
    }

    /// 端点总数（get_server_info 统计用）
    pub fn total(&self) -> usize {
        self.endpoints.len()
    }
}

impl EndpointFilter {
    /// AND 语义：全部给定条件同时满足才命中
    fn matches(&self, e: &EndpointEntry) -> bool {
        if let Some(tag) = &self.tag
            && !e.tag.eq_ignore_ascii_case(tag)
        {
            return false;
        }
        if let Some(path) = &self.path
            && !e.path.to_lowercase().contains(&path.to_lowercase())
        {
            return false;
        }
        if let Some(method) = &self.method
            && !e.method.eq_ignore_ascii_case(method)
        {
            return false;
        }
        if let Some(keyword) = &self.keyword {
            let kw = keyword.to_lowercase();
            let hit = e.operation.operation_id.as_deref().is_some_and(|s| s.to_lowercase().contains(&kw))
                || e.operation.summary.as_deref().is_some_and(|s| s.to_lowercase().contains(&kw))
                || e.operation.description.as_deref().is_some_and(|s| s.to_lowercase().contains(&kw));
            if !hit {
                return false;
            }
        }
        true
    }
}

/// 鉴权要求推导（计划 21 步骤 7 设计要点 6）：
/// - `x-auth` 扩展优先（最新 gen-doc 产物，public|jwt|admin|super_admin）
/// - 缺失时按保守语义：security 非空 → 推导 `jwt`（至少需要登录）
/// - 完全无标注（旧 spec 未重新 gen-doc）→ None，工具输出层附 note 提示
pub(crate) fn derive_auth(op: &Operation) -> Option<String> {
    op.x_auth.clone().or_else(|| {
        (op.security.as_ref().is_some_and(|s| !s.is_empty()))
            .then(|| "jwt".to_string())
    })
}

/// 单端点完整契约生成（get_endpoint 输出；schema 经 `&dyn SchemaResolverTrait` 展开）。
///
/// 依赖注入而非反向引用 schema_query 具体类型（计划 21 步骤 4 设计要点 6）。
pub(crate) fn to_detail(entry: &EndpointEntry, resolver: &dyn SchemaResolverTrait) -> EndpointDetail {
    let op = &entry.operation;

    let parameters = op
        .parameters
        .iter()
        .map(|p| {
            let mut m = serde_json::Map::new();
            m.insert("name".to_string(), serde_json::json!(p.name));
            m.insert("in".to_string(), serde_json::json!(p.location));
            m.insert("required".to_string(), serde_json::json!(p.required));
            if let Some(d) = &p.description {
                m.insert("description".to_string(), serde_json::json!(d));
            }
            if let Some(s) = &p.schema {
                m.insert("schema".to_string(), resolver.expand_default(s));
            }
            serde_json::Value::Object(m)
        })
        .collect();

    let request_body = op.request_body.as_ref().map(|rb| {
        let mut m = serde_json::Map::new();
        m.insert("required".to_string(), serde_json::json!(rb.required));
        let content: serde_json::Map<String, serde_json::Value> = rb
            .content
            .iter()
            .map(|(ct, s)| (ct.clone(), resolver.expand_default(s)))
            .collect();
        m.insert("content".to_string(), serde_json::json!(content));
        serde_json::Value::Object(m)
    });

    let mut responses: Vec<serde_json::Value> = op
        .responses
        .iter()
        .map(|(status, r)| {
            let mut m = serde_json::Map::new();
            m.insert("status".to_string(), serde_json::json!(status));
            if let Some(d) = &r.description {
                m.insert("description".to_string(), serde_json::json!(d));
            }
            if !r.content.is_empty() {
                let content: serde_json::Map<String, serde_json::Value> = r
                    .content
                    .iter()
                    .map(|(ct, s)| (ct.clone(), resolver.expand_default(s)))
                    .collect();
                m.insert("content".to_string(), serde_json::json!(content));
            }
            serde_json::Value::Object(m)
        })
        .collect();
    // 按 status 字典序稳定输出（"200" < "422" < "500" < "default" 按字符串序）
    responses.sort_by(|a, b| {
        a.get("status")
            .and_then(|s| s.as_str())
            .cmp(&b.get("status").and_then(|s| s.as_str()))
    });

    EndpointDetail {
        method: entry.method.clone(),
        path: entry.path.clone(),
        tag: entry.tag.clone(),
        operation_id: op.operation_id.clone(),
        summary: op.summary.clone(),
        description: op.description.clone(),
        parameters,
        request_body,
        responses,
        auth: derive_auth(op),
    }
}
