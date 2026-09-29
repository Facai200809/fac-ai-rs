//! 雪花 ID 序列化验证（ADR-015）。
//!
//! 验证响应 DTO 中雪花 ID 字段序列化为 JSON string，
//! 时间戳 / 小整数字段保持数字，Option 字段 Some→string / None→null。
//!
//! 所有跨 wire 的雪花 ID 字段统一使用 [`SnowflakeId`] 新类型（架构红线），
//! 不再使用逐字段 serde 属性。本测试直测该类型 + 各 DTO 字段的 wire 表现。
//!
//! 测试值使用超 2^53 的真实量级雪花 ID，才能体现 JS 精度丢失场景。

use crate::shared::schema::agent::ToolExecutionRecord;
use crate::shared::schema::chat::{ContentBlock, Conversation, MessageRecord};
use crate::shared::schema::memory::{MemoryRecord, MemoryZone};
use crate::shared::schema::mcp::McpApiDTO;
use crate::shared::schema::llm::{CreateModelRequest, UpdateModelRequest};
use crate::shared::schema::SnowflakeId;
use crate::shared::schema::skill::SkillApiDTO;
use crate::shared::schema::system::{
    AccessLog, AgentLog, Group, LoginResponse, Tenant, User, UserKind, UserRole,
};

/// 超 2^53 的真实量级雪花 ID（验证精度场景）
const SNOWFLAKE: i64 = 7_492_153_597_132_673_056;

// ── SnowflakeId 类型直测（设计红线：响应恒 string，请求兼容 string/number）──

#[test]
fn snowflake_id_序列化为字符串() {
    let v = SnowflakeId(SNOWFLAKE);
    let json = serde_json::to_value(&v).unwrap();
    assert_eq!(json, serde_json::Value::String(SNOWFLAKE.to_string()));
}

#[test]
fn snowflake_id_字符串反序列化() {
    let v: SnowflakeId =
        serde_json::from_str(&format!(r#""{SNOWFLAKE}""#)).expect("字符串雪花 ID 应可解析");
    assert_eq!(v.0, SNOWFLAKE);
}

#[test]
fn snowflake_id_数字反序列化兼容() {
    let v: SnowflakeId =
        serde_json::from_str(&format!(r#"{SNOWFLAKE}"#)).expect("数字雪花 ID 应可解析");
    assert_eq!(v.0, SNOWFLAKE);
}

#[test]
fn snowflake_id_非法字符串反序列化报错() {
    let r: Result<SnowflakeId, _> = serde_json::from_str(r#""abc""#);
    assert!(r.is_err(), "非法字符串应解析失败");
}

#[test]
fn snowflake_id_零长或非法报错() {
    let r: Result<SnowflakeId, _> = serde_json::from_str(r#""""#);
    assert!(r.is_err(), "空字符串应解析失败");
}

#[test]
fn snowflake_id_与i64互相转换() {
    assert_eq!(i64::from(SnowflakeId(SNOWFLAKE)), SNOWFLAKE);
    assert_eq!(SnowflakeId::from(SNOWFLAKE).0, SNOWFLAKE);
}

// ── 请求方向反序列化（前端按字符串回传雪花 ID，后端需兼容 string 与 number）──

#[test]
fn create_model_request_provider_id接受字符串() {
    // 前端修复前的复现场景：provider_id 以字符串回传（previously 422）
    let req: CreateModelRequest =
        serde_json::from_str(&format!(r#"{{"model_name":"m","provider_id":"{SNOWFLAKE}"}}"#))
            .expect("CreateModelRequest 的 provider_id 应为字符串可解析");
    assert_eq!(req.provider_id.0, SNOWFLAKE);
}

#[test]
fn create_model_request_provider_id仍兼容数字() {
    let req: CreateModelRequest =
        serde_json::from_str(&format!(r#"{{"model_name":"m","provider_id":{SNOWFLAKE}}}"#))
            .expect("CreateModelRequest 的 provider_id 数字也应可解析");
    assert_eq!(req.provider_id.0, SNOWFLAKE);
}

#[test]
fn update_model_request_provider_id可选且兼容字符串() {
    let some: UpdateModelRequest = serde_json::from_str(&format!(
        r#"{{"model_name":"m","provider_id":"{SNOWFLAKE}"}}"#
    ))
    .expect("UpdateModelRequest provider_id 字符串应可解析");
    let missing: UpdateModelRequest = serde_json::from_str(r#"{"model_name":"m"}"#).expect("缺省应可解析");
    assert_eq!(some.provider_id.map(|v| v.0), Some(SNOWFLAKE));
    assert_eq!(missing.provider_id, None);
}

// ── Conversation ──

#[test]
fn conversation_雪花id字段序列化为string() {
    let conv = Conversation {
        id: SNOWFLAKE.into(),
        tenant_id: SNOWFLAKE.into(),
        user_id: SNOWFLAKE.into(),
        title: "test".into(),
        model_id: Some(1001.into()),
        system_prompt: None,
        status: "active".into(),
        max_turns: 0,
        max_cost_usd: 5.0,
        total_turns: 3,
        total_cost_usd: 0.1,
        artifacts: vec![],
        agent_id: None,
        created_at: 1_700_000_000_000,
        updated_at: 1_700_000_000_001,
    };

    let json = serde_json::to_value(&conv).unwrap();
    assert!(json["id"].is_string(), "id 应为 string");
    assert_eq!(json["id"], SNOWFLAKE.to_string());
    assert!(json["tenant_id"].is_string(), "tenant_id 应为 string");
    assert!(json["user_id"].is_string(), "user_id 应为 string");
}

#[test]
fn conversation_时间戳与小整数保持数字() {
    let conv = Conversation {
        id: SNOWFLAKE.into(),
        tenant_id: SNOWFLAKE.into(),
        user_id: SNOWFLAKE.into(),
        title: "test".into(),
        model_id: Some(1001.into()),
        system_prompt: None,
        status: "active".into(),
        max_turns: 0,
        max_cost_usd: 5.0,
        total_turns: 3,
        total_cost_usd: 0.1,
        artifacts: vec![],
        agent_id: None,
        created_at: 1_700_000_000_000,
        updated_at: 1_700_000_000_001,
    };

    let json = serde_json::to_value(&conv).unwrap();
    assert!(json["created_at"].is_number(), "created_at 应为数字");
    assert!(json["updated_at"].is_number(), "updated_at 应为数字");
    assert!(json["total_turns"].is_number(), "total_turns 应为数字");
    assert!(json["max_turns"].is_number(), "max_turns 应为数字");
}

// ── MessageRecord ──

#[test]
fn message_record_雪花id序列化为string() {
    let msg = MessageRecord {
        id: SNOWFLAKE.into(),
        tenant_id: SNOWFLAKE.into(),
        conversation_id: SNOWFLAKE.into(),
        role: "user".into(),
        content: vec![ContentBlock::Text {
            text: "你好".into(),
        }],
        token_count: Some(10),
        batch: Some(1),
        turn: Some(0),
        created_at: 1_700_000_000_000,
        updated_at: 1_700_000_000_000,
    };

    let json = serde_json::to_value(&msg).unwrap();
    assert!(json["id"].is_string());
    assert!(json["tenant_id"].is_string());
    assert!(json["conversation_id"].is_string());
    // batch / turn 是小整数，保持数字
    assert!(json["batch"].is_number());
    assert!(json["turn"].is_number());
}

// ── User（含 Option group_id）──

#[test]
fn user_雪花id序列化为string且group_id_some为string() {
    let user = User {
        id: SNOWFLAKE.into(),
        tenant_id: SNOWFLAKE.into(),
        username: "alice".into(),
        role: UserRole::User,
        kind: UserKind::Platform,
        email: None,
        phone: None,
        display_name: None,
        group_id: Some(SNOWFLAKE.into()),
        status: "active".into(),
        created_at: 1_700_000_000_000,
        updated_at: 1_700_000_000_000,
    };

    let json = serde_json::to_value(&user).unwrap();
    assert!(json["id"].is_string());
    assert!(json["tenant_id"].is_string());
    assert!(json["group_id"].is_string(), "group_id=Some 应为 string");
    assert_eq!(json["group_id"], SNOWFLAKE.to_string());
}

#[test]
fn user_group_id_none序列化为null() {
    let user = User {
        id: SNOWFLAKE.into(),
        tenant_id: SNOWFLAKE.into(),
        username: "bob".into(),
        role: UserRole::User,
        kind: UserKind::Platform,
        email: None,
        phone: None,
        display_name: None,
        group_id: None,
        status: "active".into(),
        created_at: 1_700_000_000_000,
        updated_at: 1_700_000_000_000,
    };

    let json = serde_json::to_value(&user).unwrap();
    assert!(json["group_id"].is_null(), "group_id=None 应为 null");
}

// ── LoginResponse（嵌套 User）──

#[test]
fn login_response_嵌套user的id为string() {
    let resp = LoginResponse {
        token: "jwt-xxx".into(),
        expires_in: 86400,
        user: User {
            id: SNOWFLAKE.into(),
            tenant_id: SNOWFLAKE.into(),
            username: "alice".into(),
            role: UserRole::TenantAdmin,
            kind: UserKind::Platform,
            email: None,
            phone: None,
            display_name: None,
            group_id: None,
            status: "active".into(),
            created_at: 1_700_000_000_000,
            updated_at: 1_700_000_000_000,
        },
    };

    let json = serde_json::to_value(&resp).unwrap();
    assert!(json["user"]["id"].is_string(), "嵌套 user.id 应为 string");
    assert_eq!(json["user"]["id"], SNOWFLAKE.to_string());
    // expires_in 是小整数（秒），保持数字
    assert!(json["expires_in"].is_number());
}

// ── MemoryRecord（多个 Option 雪花 ID）──

#[test]
fn memory_record_option雪花id序列化正确且expires_at保持数字() {
    let mem = MemoryRecord {
        id: SNOWFLAKE.into(),
        tenant_id: SNOWFLAKE.into(),
        zone: MemoryZone::Warm,
        entity_id: SNOWFLAKE.into(),
        entity_type: "user".into(),
        key: "pref".into(),
        value: "dark-mode".into(),
        source_conversation_id: Some(SNOWFLAKE.into()),
        confidence: None,
        expires_at: Some(1_700_000_000_000),
        conversation_id: None,
        created_at: 1_700_000_000_000,
        updated_at: 1_700_000_000_000,
    };

    let json = serde_json::to_value(&mem).unwrap();
    assert!(json["id"].is_string());
    assert!(json["entity_id"].is_string());
    assert!(json["source_conversation_id"].is_string());
    assert!(json["conversation_id"].is_null(), "conversation_id=None 应为 null");
    // expires_at 是时间戳，保持数字
    assert!(json["expires_at"].is_number(), "expires_at 应为数字");
}

// ── 其余 DTO（Tenant/Group/AccessLog/AgentLog/ToolExecutionRecord）抽样验证 ──

#[test]
fn tenant_与group_雪花id序列化为string() {
    let tenant = Tenant {
        id: SNOWFLAKE.into(),
        name: "t".into(),
        status: "active".into(),
        created_at: 1,
        updated_at: 1,
    };
    let group = Group {
        id: SNOWFLAKE.into(),
        tenant_id: SNOWFLAKE.into(),
        name: "g".into(),
        description: None,
        created_at: 1,
        updated_at: 1,
    };

    let tj = serde_json::to_value(&tenant).unwrap();
    let gj = serde_json::to_value(&group).unwrap();
    assert!(tj["id"].is_string());
    assert!(gj["id"].is_string());
    assert!(gj["tenant_id"].is_string());
}

#[test]
fn access_log_与agent_log_雪花id序列化为string() {
    let access = AccessLog {
        id: SNOWFLAKE.into(),
        tenant_id: SNOWFLAKE.into(),
        user_id: SNOWFLAKE.into(),
        method: "GET".into(),
        path: "/x".into(),
        status_code: 200,
        ip: "127.0.0.1".into(),
        duration_ms: Some(10),
        created_at: 1,
        updated_at: 1,
    };
    let agent_log = AgentLog {
        id: SNOWFLAKE.into(),
        tenant_id: SNOWFLAKE.into(),
        conversation_id: SNOWFLAKE.into(),
        level: "info".into(),
        module: "test".into(),
        message: "m".into(),
        created_at: 1,
        updated_at: 1,
    };

    let aj = serde_json::to_value(&access).unwrap();
    let lj = serde_json::to_value(&agent_log).unwrap();
    assert!(aj["user_id"].is_string());
    assert!(lj["conversation_id"].is_string());
    // status_code 小整数保持数字
    assert!(aj["status_code"].is_number());
}

#[test]
fn tool_execution_record_雪花id序列化为string() {
    let rec = ToolExecutionRecord {
        id: SNOWFLAKE.into(),
        tenant_id: SNOWFLAKE.into(),
        conversation_id: SNOWFLAKE.into(),
        turn: 0,
        tool_name: "read".into(),
        tool_use_id: None,
        args: None,
        result_summary: None,
        is_error: false,
        denied_by_hook: None,
        duration_ms: Some(5),
        created_at: 1,
        updated_at: 1,
    };

    let json = serde_json::to_value(&rec).unwrap();
    assert!(json["id"].is_string());
    assert!(json["conversation_id"].is_string());
    assert!(json["turn"].is_number(), "turn 小整数保持数字");
}

// ── 资源类 DTO（plan 18/22 新增：MCP / Skill / Agent）──

#[test]
fn mcp_api_dto_id序列化为string() {
    let dto = McpApiDTO {
        id: SNOWFLAKE.into(),
        name: "codebase".into(),
        description: "代码索引".into(),
        endpoint: "https://mcp.example.com/sse".into(),
        transport: "streamable_http".into(),
        auth_type: "none".into(),
        enabled: true,
        status: "connected".into(),
        last_error: None,
        last_synced_at: Some(1_700_000_000_000),
        tools: None,
        created_at: 1_700_000_000_000,
        updated_at: 1_700_000_000_001,
    };
    let json = serde_json::to_value(&dto).unwrap();
    assert!(json["id"].is_string(), "/mcp/list 的 id 应为 string，否则前端精度截断回传后 inspect 查不到");
    assert_eq!(json["id"], SNOWFLAKE.to_string());
    // 时间戳保持数字
    assert!(json["created_at"].is_number());
    assert!(json["last_synced_at"].is_number(), "时间戳应保持数字");
}

#[test]
fn skill_api_dto_id序列化为string() {
    let dto = SkillApiDTO {
        id: SNOWFLAKE.into(),
        name: "pdf".into(),
        description: "PDF 处理".into(),
        source: "tenant".into(),
        trust: "medium".into(),
        enabled: true,
        version: "0.1.0".into(),
        author: "alice".into(),
        allowed_tools: None,
        created_at: 1_700_000_000_000,
        updated_at: 1_700_000_000_000,
    };
    let json = serde_json::to_value(&dto).unwrap();
    assert!(json["id"].is_string(), "/skill/list 的 id 应为 string");
    assert_eq!(json["id"], SNOWFLAKE.to_string());
    assert!(json["created_at"].is_number(), "时间戳应保持数字");
}

#[test]
fn agent_meta_id雪花id序列化为string() {
    let meta = crate::shared::schema::agent::AgentMeta {
        id: SNOWFLAKE.into(),
        tenant_id: SNOWFLAKE.into(),
        owner_user_id: SNOWFLAKE.into(),
        name: "材料撰写".into(),
        description: "报告输出助手".into(),
        system_prompt: "工作流".into(),
        model_id: 1001.into(),
        max_turns: 50,
        max_cost_usd: 2.5,
        enabled: true,
    };
    let json = serde_json::to_value(&meta).unwrap();
    assert!(json["id"].is_string(), "/agent/list 的 id 应为 string");
    assert!(json["tenant_id"].is_string(), "tenant_id 应为 string");
    assert!(json["owner_user_id"].is_string(), "owner_user_id 应为 string");
    // 小整数 / 浮点保持数字
    assert!(json["max_turns"].is_number());
    assert!(json["max_cost_usd"].is_number());
}