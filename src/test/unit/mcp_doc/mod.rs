//! Doc MCP 服务纯逻辑单测（计划 21，test-rule §2 按功能点拆分）。
//!
//! - [`spec_parse`]：openapi.yaml 宽松解析（spec/model.rs + spec/loader.rs）
//! - [`endpoint_query`]：端点检索索引（spec/index.rs）
//! - [`schema_expand`]：$ref 递归展开（spec/schema_query.rs）
//! - [`host_policy`]：host 回环判定（mcp_server::is_loopback_host，方案 B 安全基线）
//! - [`handler_note`]：get_endpoint 旧 spec 无鉴权标注 → note 提示（spec/api-contract §10）

pub mod endpoint_query;
pub mod handler_note;
pub mod host_policy;
pub mod schema_expand;
pub mod spec_parse;
