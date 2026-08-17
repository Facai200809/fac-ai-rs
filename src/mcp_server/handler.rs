//! MCP 工具 handler（mcp_server 私有）——`#[tool_router(server_handler)]` 装配 4 个工具。
//!
//! 全部实现为对步骤 3/4 纯查询函数（EndpointIndex / SchemaResolver）的薄封装，无 IO；
//! handler 由 `Arc` 共享、每次请求经 service_factory clone 一份（字段全 Arc，clone 零成本）。

use std::sync::Arc;

// rmcp 3.1.2 实际导出路径（计划 21 步骤 5 设计要点 7）：
// - Parameters 在 rmcp::handler::server::wrapper::Parameters
// - Json 在 crate 根（rmcp::Json）；工具错误类型是 ErrorData（无 rmcp::Error 别名）
// - RoleServer 在 crate 根；#[tool] / #[tool_router] 宏经 rmcp_macros 重导出
use rmcp::handler::server::wrapper::Parameters;
use rmcp::{ErrorData as McpError, Json, tool, tool_router};

use crate::mcp_server::dto::{
    GetEndpointParams, GetSchemaParams, GetServerInfoParams, ListEndpointsParams, ServerInfoResult,
    TagStat,
};
use crate::mcp_server::spec::index::{EndpointFilter, EndpointIndex, to_detail};
use crate::mcp_server::spec::model::SpecDoc;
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

impl ServerMeta {
    /// 从 SpecDoc 收集服务元信息（spec_updated_at 为文件 mtime 的 ISO8601 表示）
    pub fn from_spec(spec: &SpecDoc) -> Self {
        let spec_updated_at = chrono::DateTime::<chrono::Utc>::from_timestamp_millis(
            spec.file_modified_ms,
        )
        .map(|dt| dt.to_rfc3339())
        .unwrap_or_else(|| "unknown".to_string());
        ServerMeta {
            title: spec.info.title.clone(),
            version: spec.info.version.clone(),
            description: spec.info.description.clone(),
            spec_file: spec.source_path.clone(),
            spec_updated_at,
            schema_count: spec.schemas.len(),
        }
    }
}

impl DocMcpHandler {
    pub fn new(
        index: Arc<EndpointIndex>,
        resolver: Arc<SchemaResolver>,
        meta: Arc<ServerMeta>,
    ) -> Self {
        Self {
            index,
            resolver,
            meta,
        }
    }
}

#[tool_router(server_handler)]
impl DocMcpHandler {
    /// 按 tag / 路径 / 方法 / 关键词检索 gateway 接口清单（窄返回，先筛后取）
    #[tool(name = "list_endpoints", description = "检索 gateway 的全部 HTTP 接口清单。支持按 tag、路径子串、HTTP 方法、关键词过滤；返回每条接口的方法、路径、所属 tag 与摘要。先用本工具缩小范围，再调 get_endpoint 获取单接口完整契约。")]
    pub async fn list_endpoints(
        &self,
        Parameters(params): Parameters<ListEndpointsParams>,
    ) -> Result<Json<serde_json::Value>, McpError> {
        let limit = params.limit.clamp(1, 200);
        let filter = EndpointFilter::from(&params);
        let (total, items) = self.index.list(&filter, limit);
        tracing::debug!(total, returned = items.len(), "list_endpoints 调用");
        let mut value = serde_json::json!({ "total": total, "items": items });
        // 旧 spec（未重新 gen-doc）无 x-auth 标注 → items 的 auth 为 null，结果顶层附 note
        // 提示（与 get_endpoint 的 note 同语义，见 spec/api-contract §10「鉴权要求」兜底）。
        if items.iter().any(|i| i.auth.is_none()) {
            value["note"] = serde_json::json!(
                "部分端点 spec 未标注鉴权，请确认 openapi.yaml 已由最新 gateway 生成"
            );
        }
        Ok(Json(value))
    }

    /// 获取单接口完整契约（参数 / 请求体 / 响应 / 鉴权要求，schema 已展开）
    #[tool(name = "get_endpoint", description = "获取单个 gateway 接口的完整契约：路径参数、查询参数、请求体、各状态码响应（schema 均已递归展开）、鉴权要求。需要先知道接口的 method 与 path（用 list_endpoints 查询）。")]
    pub async fn get_endpoint(
        &self,
        Parameters(params): Parameters<GetEndpointParams>,
    ) -> Result<Json<serde_json::Value>, McpError> {
        match self.index.get_by_key(&params.method, &params.path) {
            Some(entry) => {
                let detail = to_detail(entry, self.resolver.as_resolver());
                let mut value = serde_json::to_value(detail)
                    .map_err(|e| McpError::internal_error(format!("序列化端点契约失败：{e}"), None))?;
                // 旧 spec（未重新 gen-doc）无 x-auth 标注 → 附 note 提示，不臆造 public（计划 21 步骤 7）。
                // 注意：EndpointDetail 未 skip_serializing_if，auth=None 序列化为 "auth": null，
                // `value.get("auth")` 返回 Some(&Null) 不能判定缺失——统一用 `value["auth"].is_null()`
                // 覆盖「键缺失」与「值为 null」两种形态。
                if value["auth"].is_null() {
                    value["note"] = serde_json::json!(
                        "该端点 spec 未标注鉴权，请确认 openapi.yaml 已由最新 gateway 生成"
                    );
                }
                Ok(Json(value))
            }
            None => Ok(Json(serde_json::json!({
                "error": format!("未找到端点 {} {}", params.method.to_uppercase(), params.path),
                "hint": "可先用 list_endpoints 确认路径与 HTTP 方法",
                "suggestions": suggest_paths(&self.index, &params.path),
            }))),
        }
    }

    /// 按名称解析 component schema 并递归展开 $ref 字段树
    #[tool(name = "get_schema", description = "按名称获取 OpenAPI component schema，并递归展开其中全部 $ref 引用为自包含 JSON 树（循环引用与超出深度的位置保留 $ref 标注）。名称如 UserDTO / ChatAcceptResponse，不含前缀。")]
    pub async fn get_schema(
        &self,
        Parameters(params): Parameters<GetSchemaParams>,
    ) -> Result<Json<serde_json::Value>, McpError> {
        let depth = params.depth.clamp(1, 10);
        match self.resolver.by_name(&params.name) {
            Some(schema) => {
                let expanded = self.resolver.expand(schema, ExpandOptions { max_depth: depth });
                Ok(Json(expanded))
            }
            None => Ok(Json(serde_json::json!({
                "error": format!("未找到 component schema：{}", params.name),
                "hint": "名称不含 #/components/schemas/ 前缀；可先用 get_endpoint 或 list_endpoints 确认接口引用的 schema 名称",
                "suggestions": suggest_schemas(&self.resolver, &params.name),
            }))),
        }
    }

    /// 服务信息与接口统计（title / 版本 / 端点数 / tag 清单 / spec 时间戳）
    #[tool(name = "get_server_info", description = "获取 doc MCP 服务信息：spec 标题与版本、接口与 schema 总数、全部 tag 清单（含各 tag 端点数）、spec 文件更新时间。用于判断契约新旧与规划查询范围。")]
    pub async fn get_server_info(
        &self,
        Parameters(_params): Parameters<GetServerInfoParams>,
    ) -> Result<Json<ServerInfoResult>, McpError> {
        Ok(Json(ServerInfoResult {
            title: self.meta.title.clone(),
            version: self.meta.version.clone(),
            description: self.meta.description.clone(),
            spec_file: self.meta.spec_file.clone(),
            spec_updated_at: self.meta.spec_updated_at.clone(),
            endpoint_count: self.index.total(),
            schema_count: self.meta.schema_count,
            tags: tag_stats(&self.index),
        }))
    }
}

impl From<&ListEndpointsParams> for EndpointFilter {
    fn from(p: &ListEndpointsParams) -> Self {
        EndpointFilter {
            tag: p.tag.clone(),
            path: p.path.clone(),
            method: p.method.clone(),
            keyword: p.keyword.clone(),
        }
    }
}

/// tag 统计（按端点归属 tag 计数，按名称排序；无 tag 端点不计入清单）
fn tag_stats(index: &EndpointIndex) -> Vec<TagStat> {
    let mut counts: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    // 通过 list 全量枚举获取 tag（索引端点私有，经公开查询函数访问）
    let (_, items) = index.list(&EndpointFilter::default(), usize::MAX);
    for item in items {
        if !item.tag.is_empty() {
            *counts.entry(item.tag).or_default() += 1;
        }
    }
    counts
        .into_iter()
        .map(|(name, endpoint_count)| TagStat {
            name,
            endpoint_count,
        })
        .collect()
}

/// 相似路径建议（get_endpoint 未命中时返回，最多 5 条）：
/// 路径包含输入子串（大小写不敏感）或首段相同（如 /message/create 与 /message/list 同属 /message）
fn suggest_paths(index: &EndpointIndex, path: &str) -> Vec<String> {
    let lowered = path.to_lowercase();
    let first_seg = path.trim_start_matches('/').split('/').next().unwrap_or("");
    let (_, items) = index.list(&EndpointFilter::default(), usize::MAX);
    let mut out = Vec::new();
    for item in items {
        if out.len() >= 5 {
            break;
        }
        let p = item.path.to_lowercase();
        let same_first = !first_seg.is_empty()
            && p.trim_start_matches('/').split('/').next().is_some_and(|s| s == first_seg);
        if lowered.is_empty() || p.contains(&lowered) || same_first {
            out.push(format!("{} {}", item.method, item.path));
        }
    }
    out
}

/// 相似 schema 名称建议（get_schema 未命中时返回，最多 5 条）：
/// 优先子串包含（大小写不敏感），其次编辑距离（levenshtein ≤ 3），按距离升序
fn suggest_schemas(resolver: &SchemaResolver, name: &str) -> Vec<String> {
    let names = resolver.all_names();
    let lowered = name.to_lowercase();
    let mut contained: Vec<String> = names
        .iter()
        .filter(|n| n.to_lowercase().contains(&lowered))
        .cloned()
        .collect();
    contained.sort_by_key(|n| n.len());
    if !contained.is_empty() {
        return contained.into_iter().take(5).collect();
    }

    let mut by_dist: Vec<(String, usize)> = names
        .iter()
        .map(|n| (n.clone(), levenshtein(name, n)))
        .filter(|(_, d)| *d <= 3)
        .collect();
    by_dist.sort_by_key(|(_, d)| *d);
    by_dist.into_iter().take(5).map(|(n, _)| n).collect()
}

/// 编辑距离（仅用于 schema 名称建议，小规模计算）
fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            let cost = if ca == cb { 0 } else { 1 };
            cur.push((prev[j] + 1).min(cur[j] + 1).min(prev[j + 1] + cost));
        }
        prev = cur;
    }
    prev[b.len()]
}
