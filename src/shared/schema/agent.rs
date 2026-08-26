//! Agent 定义共享类型——用户自定义 agent 的资源资产模型（ADR-031）。
//!
//! 本模块只定义数据结构（纯数据、无 IO）。管理路径（gateway）与运行时装配
//! （agent 层 resolve_def）共用此处的 DTO，避免在应用层再造平行结构。

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::mcp::{McpApiDTO, McpServerMeta};
use super::skill::{SkillApiDTO, SkillMeta};
use crate::shared::schema::model_dto;

/// 资源可见性（ADR-031 §12.2）。
///
/// 只作用于 skill / mcp 这类"可被关联 / 市场可见"的资源；agent 自身是个人自用资产，不设可见性。
/// `Global` 仅 skill 可用，mcp 不允许（mcp 不上市场）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Visibility {
    /// 仅自己（owner_user_id）可见
    Private,
    /// 租户空间内可见
    Tenant,
    /// 全局可见（市场）——仅 skill 可用，mcp 禁用
    Global,
}

impl Visibility {
    /// 序列化为 DB 存储字符串
    pub fn to_db_str(&self) -> &'static str {
        match self {
            Visibility::Private => "private",
            Visibility::Tenant => "tenant",
            Visibility::Global => "global",
        }
    }

    /// 从 DB 字符串解析（未知值返回 None）
    pub fn from_db_str(s: &str) -> Option<Self> {
        match s {
            "private" => Some(Visibility::Private),
            "tenant" => Some(Visibility::Tenant),
            "global" => Some(Visibility::Global),
            _ => None,
        }
    }
}

// 默认租户可见（非私有）：derive 会取首个变体 Private，故手动实现
#[allow(clippy::derivable_impls)]
impl Default for Visibility {
    fn default() -> Self {
        Visibility::Tenant
    }
}

/// agent 定义元数据（管理/装配共用的契约 DTO）。
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AgentMeta {
    #[serde(serialize_with = "crate::shared::schema::serde_helpers::serialize_snowflake_id")]
    #[schema(value_type = String)]
    pub id: i64,
    #[serde(serialize_with = "crate::shared::schema::serde_helpers::serialize_snowflake_id")]
    #[schema(value_type = String)]
    pub tenant_id: i64,
    /// 个人 owner（ADR-031）：0 = 平台虚拟用户 0（系统保留）
    #[serde(serialize_with = "crate::shared::schema::serde_helpers::serialize_snowflake_id")]
    #[schema(value_type = String)]
    pub owner_user_id: i64,
    pub name: String,
    pub description: String,
    /// Custom system prompt（指导主体段，注入完整 system_prompt 最末段）
    pub system_prompt: String,
    /// 绑定的 model_id（ADR-033 决策 5）
    #[serde(serialize_with = "crate::shared::schema::serde_helpers::serialize_snowflake_id")]
    #[schema(value_type = String)]
    pub model_id: i64,
    /// 预算：轮次上限（0 = 无限制）
    pub max_turns: i32,
    /// 预算：成本上限（美元，0 = 无限制）
    pub max_cost_usd: f64,
    pub enabled: bool,
}

/// 创建 agent 定义请求体。
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CreateAgentRequest {
    /// agent 名（同租户 + 同 owner 下唯一）
    pub name: String,
    pub description: String,
    /// Custom system prompt（指导主体段）
    pub system_prompt: String,
    /// 绑定的 model_id（ADR-033 决策 5）
    pub model_id: Option<i64>,
    /// 预算：轮次上限（默认 0 = 无限制）
    #[serde(default)]
    pub max_turns: i32,
    /// 预算：成本上限美元（默认 0 = 无限制）
    #[serde(default)]
    pub max_cost_usd: f64,
}

/// 更新 agent 定义请求体（全字段可选，更新传入的非空字段）。
#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
pub struct UpdateAgentRequest {
    pub name: Option<String>,
    pub description: Option<String>,
    pub system_prompt: Option<String>,
    pub model_id: Option<i64>,
    pub max_turns: Option<i32>,
    pub max_cost_usd: Option<f64>,
    pub enabled: Option<bool>,
}

/// 可见性管理请求体（PATCH skill/mcp visibility）。
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct VisibilityRequest {
    /// private | tenant | global（mcp 拒绝 global）
    pub visible: String,
}

/// agent ↔ skill 绑定载荷（bind / unbind 请求体）。
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct SkillBinding {
    pub agent_id: i64,
    pub skill_id: i64,
}

/// agent ↔ mcp server 绑定载荷（bind / unbind 请求体）。
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct McpBinding {
    pub agent_id: i64,
    pub mcp_server_id: i64,
}

/// 装配聚合：运行时可用的 agent 能力面（步骤 04 resolve_def 产出）。
///
/// 含 agent 定义本身 + 绑定的 skill / mcp 集合；skill/mcp 的 `owner_user_id`
/// 供步骤 05 运行时拷贝时保留出处（审计留痕）。
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct AgentDef {
    pub meta: AgentMeta,
    pub skills: Vec<SkillMeta>,
    pub mcps: Vec<McpServerMeta>,
}

/// 绑定 skill 的轻量展示项（列表入口用，含雪花 ID 供解绑/详情定位）。
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct AgentSkillBrief {
    #[serde(serialize_with = "crate::shared::schema::serde_helpers::serialize_snowflake_id")]
    #[schema(value_type = String)]
    pub id: i64,
    pub name: String,
    pub description: String,
    pub enabled: bool,
}

/// 绑定 MCP server 的轻量展示项（列表入口用，含雪花 ID 供解绑/详情定位）。
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct AgentMcpBrief {
    #[serde(serialize_with = "crate::shared::schema::serde_helpers::serialize_snowflake_id")]
    #[schema(value_type = String)]
    pub id: i64,
    pub name: String,
    pub description: String,
    pub endpoint: String,
    pub enabled: bool,
}

/// Agent 列表入口 item：`AgentMeta` 字段平铺 + 绑定 skill/mcp 轻量摘要。
///
/// 使用 `#[serde(flatten)]` 复用 `AgentMeta`，避免重复定义字段；
/// 绑定集只含轻量展示项（id + 展示字段），不携带 tools / 路径等内部详情。
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct AgentListItem {
    #[serde(flatten)]
    #[schema(no_recursion)]
    pub meta: AgentMeta,
    pub skills: Vec<AgentSkillBrief>,
    pub mcps: Vec<AgentMcpBrief>,
}

/// Agent 详情响应：`AgentMeta` 字段平铺 + 完整绑定集（`SkillApiDTO` / `McpApiDTO`，含 tools 缓存）。
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct AgentDetail {
    #[serde(flatten)]
    #[schema(no_recursion)]
    pub meta: AgentMeta,
    pub skills: Vec<SkillApiDTO>,
    pub mcps: Vec<McpApiDTO>,
}

/// 工具执行审计记录。
///
/// 对应 `agent_tool_executions` 表，是工具执行审计的结构化传输对象（雪花 ID 序列化为 string）。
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