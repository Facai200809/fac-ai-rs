//! MCP 共享类型——server 元数据与 DB 持久化的统一结构。
//!
//! 传输形式本期仅 Streamable HTTP（ADR-009 决策 3）。
//! 本模块只定义数据结构（纯数据、无 IO），DB 操作在 agent 层完成。
//! 本模块为内部类型（CLI 管理 + agent 装配用），非 HTTP API DTO，豁免契约检查。
//! selfcheck:ignore-contract

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// 认证方式（决定 add 时如何注入 Authorization header）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum McpAuthType {
    /// 无认证
    None,
    /// Bearer token（Authorization: Bearer \<secret\>）
    Bearer,
    /// API Key（Authorization: ApiKey \<secret\>）
    ApiKey,
}

impl McpAuthType {
    /// 序列化为 DB 存储字符串
    pub fn to_db_str(&self) -> &'static str {
        match self {
            McpAuthType::None => "none",
            McpAuthType::Bearer => "bearer",
            McpAuthType::ApiKey => "api_key",
        }
    }

    /// 从 DB 字符串解析（未知值返回 None）
    pub fn from_db_str(s: &str) -> Option<Self> {
        match s {
            "none" => Some(McpAuthType::None),
            "bearer" => Some(McpAuthType::Bearer),
            "api_key" => Some(McpAuthType::ApiKey),
            _ => None,
        }
    }
}

/// MCP 传输形式（ADR-041：多传输；按存储值强制分派）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum McpTransport {
    /// 自动探测（运行时 GET 分类；默认，兼容存量未知值）
    #[default]
    Auto,
    /// Streamable HTTP（POST 驱动，强制，不探测）
    StreamableHttp,
    /// legacy SSE（GET 事件流 + POST 消息端点，强制，不探测）
    Sse,
}

impl McpTransport {
    /// 序列化为 DB 存储字符串（与 agent_mcp_servers.transport 列对齐）
    pub fn to_db_str(&self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::StreamableHttp => "streamable_http",
            Self::Sse => "sse",
        }
    }

    /// 从 DB 字符串解析（未知值兜底 Auto——运行时探测自愈，兼容存量数据）
    pub fn from_db_str(s: &str) -> Self {
        match s {
            "sse" => Self::Sse,
            "streamable_http" => Self::StreamableHttp,
            _ => Self::Auto, // "auto" 及一切未知值 → 探测
        }
    }
}

/// server 运行态（CLI list 展示与诊断用；非装配依据——装配只看 enabled）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum McpServerStatus {
    /// 尚未尝试握手（新建）
    #[default]
    Unknown,
    /// 最近一次握手 + tools/list 成功
    Connected,
    /// 最近一次握手/调用失败（last_error 存原因）
    Failed,
}

impl McpServerStatus {
    /// 序列化为 DB 存储字符串
    pub fn to_db_str(&self) -> &'static str {
        match self {
            McpServerStatus::Unknown => "unknown",
            McpServerStatus::Connected => "connected",
            McpServerStatus::Failed => "failed",
        }
    }

    /// 从 DB 字符串解析（未知值返回 Unknown）
    pub fn from_db_str(s: &str) -> Self {
        match s {
            "connected" => McpServerStatus::Connected,
            "failed" => McpServerStatus::Failed,
            _ => McpServerStatus::Unknown,
        }
    }
}

/// MCP server 元数据（CLI 管理与首 turn 装配的基础）
///
/// 注意：`auth_secret` **不进入**此结构（明文永不跨越 DB 边界），
/// store 层单独用密文读写。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct McpServerMeta {
    /// server 名（1-64 字符，唯一约束 tenant_id + name + deleted_at）
    pub name: String,
    /// 描述（CLI list 展示）
    pub description: String,
    /// Streamable HTTP 端点 URL
    pub endpoint: String,
    /// 传输形式（三态：auto | streamable_http | sse，ADR-041 按存储值强制分派）
    pub transport: McpTransport,
    /// 认证方式
    pub auth_type: McpAuthType,
    /// 是否启用（首 turn 装配过滤）
    pub enabled: bool,
    /// 运行态
    pub status: McpServerStatus,
    /// 最近一次失败原因（None = 无）
    pub last_error: Option<String>,
    /// 最近一次成功 tools/list 时间戳（毫秒，None = 未同步）
    pub last_synced_at: Option<i64>,
    /// 个人 owner（ADR-031）：0 = 平台虚拟用户 0（系统保留）——雪花 ID 类型，接受 string/number
    pub owner_user_id: crate::shared::schema::SnowflakeId,
    /// 可见性（ADR-031）：仅 private | tenant（mcp 不上市场，无 global）
    pub visibility: crate::shared::schema::agent::Visibility,
}

/// MCP server API 响应 DTO（不含 auth_secret 密文）
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct McpApiDTO {
    /// 雪花 ID 类型
    pub id: crate::shared::schema::SnowflakeId,
    pub name: String,
    pub description: String,
    pub endpoint: String,
    pub transport: String,
    pub auth_type: String,
    pub enabled: bool,
    pub status: String,
    pub last_error: Option<String>,
    pub last_synced_at: Option<i64>,
    /// 握手拉取的工具清单缓存（None = 尚未同步）
    pub tools: Option<Vec<McpToolInfo>>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// MCP server 注册请求
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CreateMcpRequest {
    pub name: String,
    pub endpoint: String,
    pub description: Option<String>,
    pub auth_type: Option<String>,
    pub auth_secret: Option<String>,
    /// 传输形式 Optional；None = auto（运行时探测）。合法：auto/streamable_http/sse
    pub transport: Option<String>,
}

/// MCP 工具清单项（inspect 返回，也是 tools 缓存列的元素结构）
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct McpToolInfo {
    pub name: String,
    pub description: String,
    /// 参数 JSON Schema（tools/list 直通 inputSchema；无则为 NULL）
    pub input_schema: Option<serde_json::Value>,
}

/// MCP inspect 响应
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct McpToolListResponse {
    pub server_name: String,
    pub status: String,
    pub tools: Vec<McpToolInfo>,
    pub error: Option<String>,
}
