//! 4 个 MCP 工具的输入 / 输出 DTO（mcp_server 私有）。
//!
//! rmcp `#[tool]` 宏要求参数经 `Parameters<T>` 包装且 `T: Deserialize + JsonSchema`
//! （rmcp 复用 schemars 生成 input_schema）；输出经 `Json<T>` 包装（JSON 文本内容）。
//! DTO 全部为扁平结构、字段可空，`limit` / `depth` 用 serde default 而非必填，
//! 避免 LLM 少传参数导致校验失败。

use rmcp::schemars::JsonSchema; // rmcp 重导出 schemars（server feature 启用），避免为 DTO 新增直接依赖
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

/// limit 默认值（50）
fn default_limit() -> usize {
    50
}

/// depth 默认值（5）
fn default_depth() -> usize {
    5
}
