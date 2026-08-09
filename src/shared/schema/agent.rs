//! Agent 运行时 DTO 定义。
//!
//! `ToolExecutionRecord` 对应 `agent_tool_executions` 表，
//! 是工具执行审计的结构化传输对象。

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::shared::schema::model_dto;

/// 工具执行审计记录
///
/// 记录每次工具调用的完整信息：调用参数、结果摘要、是否出错、
/// 是否被 Hook 拦截、执行耗时等。支持按 conversation 回放执行轨迹。
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ToolExecutionRecord {
    #[serde(serialize_with = "crate::shared::schema::serde_helpers::serialize_snowflake_id")]
    #[schema(value_type = String)]
    pub id: i64,
    #[serde(serialize_with = "crate::shared::schema::serde_helpers::serialize_snowflake_id")]
    #[schema(value_type = String)]
    pub tenant_id: i64,
    #[serde(serialize_with = "crate::shared::schema::serde_helpers::serialize_snowflake_id")]
    #[schema(value_type = String)]
    pub conversation_id: i64,
    pub turn: i32,
    pub tool_name: String,
    pub tool_use_id: Option<String>,
    pub args: Option<serde_json::Value>,
    pub result_summary: Option<String>,
    pub is_error: bool,
    pub denied_by_hook: Option<String>,
    pub duration_ms: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
}
model_dto!(
    ToolExecutionRecord,
    crate::shared::models::agent::tool_execution::Model,
    {
        id, tenant_id, conversation_id, turn, tool_name, tool_use_id, args, result_summary,
        is_error, denied_by_hook, duration_ms, created_at, updated_at
    }
);
