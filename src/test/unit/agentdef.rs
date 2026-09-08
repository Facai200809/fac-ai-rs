//! agentdef 运行时装配模块单元测试（ADR-031 / plan 22 步骤 4/5）。
//!
//! 纯逻辑 + 文件系统（可跑通）：
//! - `Visibility` DB 字符串往返 / 默认值
//! - `AgentMeta` 序列化往返
//! - `materialize_skills` 沙箱拷贝（整目录 / 跟随式更新 / source.json / 单点失败跳过）
//!
//! 活体 PostgreSQL（#[ignore]）：
//! - `resolve_def` 绑定集完整返回 / 禁用 agent 返回 None

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::agent::external::agentdef;
use crate::shared::schema::agent::{
    AgentDetail, AgentListItem, AgentMcpBrief, AgentMeta, AgentSkillBrief, Visibility,
};
use crate::shared::schema::mcp::McpApiDTO;
use crate::shared::schema::skill::{SkillApiDTO, SkillMeta, SkillSource, SkillTrustLevel};

// ════════════════════════════════════════════════════════════════
// Visibility —— 纯逻辑往返
// ════════════════════════════════════════════════════════════════

#[test]
fn visibility_三枚举_db字符串往返() {
    for v in [Visibility::Private, Visibility::Tenant, Visibility::Global] {
        let s = v.to_db_str();
        assert_eq!(Visibility::from_db_str(s), Some(v), "往返失败：{s}");
    }
    assert_eq!(Visibility::Private.to_db_str(), "private");
    assert_eq!(Visibility::Tenant.to_db_str(), "tenant");
    assert_eq!(Visibility::Global.to_db_str(), "global");
}

#[test]
fn visibility_未知值返回空() {
    assert_eq!(Visibility::from_db_str("unknown"), None);
    assert_eq!(Visibility::from_db_str(""), None);
    assert_eq!(Visibility::from_db_str("GLOBAL"), None, "大写不应被接受");
}

#[test]
fn visibility_默认值为租户可见() {
    assert_eq!(Visibility::default(), Visibility::Tenant);
}

// ════════════════════════════════════════════════════════════════
// AgentMeta —— 序列化（非对称：序列化输出 string，反序列化收 i64 数字）
// ════════════════════════════════════════════════════════════════

#[test]
fn agent_meta_雪花id序列化为string_反序列化仍收数字() {
    let meta = AgentMeta {
        id: 123.into(),
        tenant_id: 7.into(),
        owner_user_id: 9.into(),
        name: "材料撰写".into(),
        description: "报告输出助手".into(),
        system_prompt: "两阶段工作流".into(),
        model_id: 1001.into(),
        max_turns: 50,
        max_cost_usd: 2.5,
        enabled: true,
    };
    let json = serde_json::to_value(&meta).expect("序列化失败");
    // ADR-015：响应 DTO 雪花 ID 序列化为 string，避免前端 JS 精度截断
    assert!(json["id"].is_string(), "id 应为 string");
    assert!(json["tenant_id"].is_string(), "tenant_id 应为 string");
    assert!(json["owner_user_id"].is_string(), "owner_user_id 应为 string");
    // 时间戳 / 小整数字段保持数字
    assert_eq!(json["max_turns"], 50);
    assert_eq!(json["max_cost_usd"], 2.5);

    // 反序列化方向不配 deserialize_with，仍按 i64 数字解析（请求/装配侧不受影响）
    let back: AgentMeta = serde_json::from_value(serde_json::json!({
        "id": 123,
        "tenant_id": 7,
        "owner_user_id": 9,
        "name": "材料撰写",
        "description": "报告输出助手",
        "system_prompt": "两阶段工作流",
        "model_id": 1001,
        "max_turns": 50,
        "max_cost_usd": 2.5,
        "enabled": true,
    }))
    .expect("反序列化失败");
    assert_eq!(back.id, meta.id);
    assert_eq!(back.owner_user_id.0, 9);
    assert_eq!(back.model_id, meta.model_id);
    assert!(back.enabled);
}

// ════════════════════════════════════════════════════════════════
// AgentListItem / AgentDetail —— detail/list 绑定集响应
// ════════════════════════════════════════════════════════════════

/// 构造 AgentMeta 测试实例
fn sample_meta() -> AgentMeta {
    AgentMeta {
        id: 7_492_153_597_132_673_056.into(),
        tenant_id: 7.into(),
        owner_user_id: 9.into(),
        name: "材料撰写".into(),
        description: "报告输出助手".into(),
        system_prompt: "两阶段工作流".into(),
        model_id: 1001.into(),
        max_turns: 50,
        max_cost_usd: 2.5,
        enabled: true,
    }
}

#[test]
fn agent_list_item_meta平铺且绑定集轻量id为string() {
    let item = AgentListItem {
        meta: sample_meta(),
        skills: vec![AgentSkillBrief {
            id: 7_492_153_597_132_673_057.into(),
            name: "doc-agent".into(),
            description: "文档助手".into(),
            enabled: true,
        }],
        mcps: vec![AgentMcpBrief {
            id: 7_492_153_597_132_673_058.into(),
            name: "mcp-server".into(),
            description: "外部工具".into(),
            endpoint: "https://mcp.example.com".into(),
            enabled: true,
        }],
    };
    let json = serde_json::to_value(&item).expect("序列化失败");
    // #[serde(flatten)]：AgentMeta 字段平铺在顶层，不嵌套 meta 对象
    assert!(
        json.get("meta").is_none(),
        "AgentMeta 应被 flatten，不应出现嵌套 meta 对象"
    );
    assert_eq!(json["id"], "7492153597132673056".to_string());
    assert_eq!(json["name"], "材料撰写");
    // 绑定集为数组，其 id 亦为 string
    assert_eq!(json["skills"][0]["id"], "7492153597132673057".to_string());
    assert_eq!(json["mcps"][0]["name"], "mcp-server");
}

#[test]
fn agent_detail_完整绑定集含schema字段与id字符串() {
    let detail = AgentDetail {
        meta: sample_meta(),
        skills: vec![SkillApiDTO {
            id: 7_492_153_597_132_673_057.into(),
            name: "doc-agent".into(),
            description: "文档助手".into(),
            source: "tenant".into(),
            trust: "medium".into(),
            enabled: true,
            version: "0.0.0".into(),
            author: "unknown".into(),
            allowed_tools: None,
            created_at: 1_700_000_000_000,
            updated_at: 1_700_000_000_000,
        }],
        mcps: vec![McpApiDTO {
            id: 7_492_153_597_132_673_058.into(),
            name: "mcp-server".into(),
            description: "外部工具".into(),
            endpoint: "https://mcp.example.com".into(),
            transport: "streamable_http".into(),
            auth_type: "none".into(),
            enabled: true,
            status: "connected".into(),
            last_error: None,
            last_synced_at: None,
            tools: None,
            created_at: 1_700_000_000_000,
            updated_at: 1_700_000_000_000,
        }],
    };
    let json = serde_json::to_value(&detail).expect("序列化失败");
    assert!(json.get("meta").is_none(), "meta 应被 flatten");
    assert_eq!(json["id"], "7492153597132673056".to_string());
    assert_eq!(json["skills"][0]["source"], "tenant");
    assert_eq!(json["mcps"][0]["id"], "7492153597132673058".to_string());
    assert!(json["mcps"][0]["tools"].is_null(), "tools None 应为 null");
}

// ════════════════════════════════════════════════════════════════
// materialize_skills —— 沙箱运行时拷贝
// ════════════════════════════════════════════════════════════════

/// 建独立临时目录（进程号 + 计数器防冲突），调用方负责清理
fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "facai-agentdef-test-{}-{}-{}",
        tag,
        std::process::id(),
        n
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 构造一个含 SKILL.md + 捆绑脚本的 skill 原主目录
fn make_source_skill(base: &Path, name: &str, body: &str) {
    let dir = base.join(name);
    std::fs::create_dir_all(dir.join("scripts")).unwrap();
    std::fs::write(dir.join("SKILL.md"), body).unwrap();
    std::fs::write(dir.join("scripts").join("aggregate.ts"), "export {}").unwrap();
}

fn skill_meta(name: &str, base_dir: PathBuf, visibility: Visibility) -> SkillMeta {
    SkillMeta {
        name: name.into(),
        description: "测试技能".into(),
        location: format!("{}/SKILL.md", base_dir.display()),
        base_dir: base_dir.to_string_lossy().into_owned(),
        source: SkillSource::Tenant,
        trust: SkillTrustLevel::Medium,
        enabled: true,
        version: "0.0.0".into(),
        author: "tester".into(),
        owner_user_id: 42.into(),
        visibility,
    }
}

#[tokio::test]
async fn materialize_skills_全量拷贝进沙箱并改写路径() {
    let root = temp_dir("copy");
    let src = root.join("data-analysis");
    make_source_skill(&root, "data-analysis", "# data-analysis\n图表汇总");

    let ws = temp_dir("copy-ws");
    let metas = vec![skill_meta("data-analysis", src.clone(), Visibility::Global)];

    let out = agentdef::materialize_skills(&ws, &metas)
        .await
        .expect("materialize_skills 失败");

    assert_eq!(out.len(), 1);
    let m = &out[0];
    assert!(!m.base_dir.contains(&src.to_string_lossy().into_owned()),
        "物化后 base_dir 必须指向沙箱，而非原主");
    assert!(m.base_dir.ends_with("/.agents/skills/data-analysis"),
            "base_dir 不正确：{}", m.base_dir);

    let skill_root = ws.join(".agents").join("skills").join("data-analysis");
    assert!(skill_root.join("SKILL.md").is_file(), "SKILL.md 应拷贝到沙箱");
    assert!(skill_root.join("scripts").join("aggregate.ts").is_file(), "捆绑脚本应被拷贝");
    assert!(m.location.ends_with("SKILL.md"), "location 指向沙箱 SKILL.md");
}

#[tokio::test]
async fn materialize_skills_跟随式更新源覆盖目标() {
    let root = temp_dir("follow");
    let src = root.join("report-skill");
    make_source_skill(&root, "report-skill", "# v1");

    let ws = temp_dir("follow-ws");
    let metas = vec![skill_meta("report-skill", src.clone(), Visibility::Tenant)];

    agentdef::materialize_skills(&ws, &metas).await.unwrap();

    // 篡改沙箱：写入一个源里没有的"多余"文件
    let skill_root = ws.join(".agents").join("skills").join("report-skill");
    std::fs::write(skill_root.join("stale.txt"), "旧文件").unwrap();
    // 更新源内容到 v2
    std::fs::write(src.join("SKILL.md"), "# v2").unwrap();

    // 再次物化 → 目标多余文件被清理、源修改被覆盖
    agentdef::materialize_skills(&ws, &metas).await.unwrap();

    assert!(!skill_root.join("stale.txt").exists(), "沙箱多余文件应被清理（跟随式更新）");
    let body = std::fs::read_to_string(skill_root.join("SKILL.md")).unwrap();
    assert_eq!(body, "# v2", "源内容更新应覆盖到沙箱");
}

#[tokio::test]
async fn materialize_skills_write_source_json审计留痕() {
    let root = temp_dir("meta");
    let src = root.join("audit-skill");
    make_source_skill(&root, "audit-skill", "# audit");

    let ws = temp_dir("meta-ws");
    let metas = vec![skill_meta("audit-skill", src.clone(), Visibility::Global)];

    agentdef::materialize_skills(&ws, &metas).await.unwrap();

    let skill_root = ws.join(".agents").join("skills").join("audit-skill");
    let raw = std::fs::read_to_string(skill_root.join("source.json"))
        .expect("source.json 应写入沙箱");
    let v: serde_json::Value = serde_json::from_str(&raw).expect("source.json 应为合法 JSON");

    assert_eq!(v["owner_user_id"], 42);
    assert_eq!(v["visibility"], "global");
    assert_eq!(v["author"], "tester");
    assert_eq!(v["original_base_dir"], src.to_string_lossy().into_owned());
}

#[tokio::test]
async fn materialize_skills_单skill原本缺失跳过不阻断() {
    let root = temp_dir("skip");
    let good_src = root.join("good-skill");
    make_source_skill(&root, "good-skill", "# good");

    let ws = temp_dir("skip-ws");
    let missing_base = temp_dir("missing-base").join("ghost-skill");
    let metas = vec![
        skill_meta("good-skill", good_src, Visibility::Tenant),
        skill_meta("ghost-skill", missing_base, Visibility::Tenant),
    ];

    let out = agentdef::materialize_skills(&ws, &metas)
        .await
        .expect("单个 skill 失败不应使整体返回错误");
    assert_eq!(out.len(), 1, "缺失原本的 skill 应被跳过，仅返回可用的");
    assert_eq!(out[0].name, "good-skill");
}

// ════════════════════════════════════════════════════════════════
// resolve_def —— 装配查询（活体 PostgreSQL，#[ignore]）
// ════════════════════════════════════════════════════════════════

use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, Set};

use crate::shared::config::loader::AppConfig;
use crate::shared::db::connector;
use crate::shared::models::agent::{
    agent_def, agent_mcp_binding, agent_mcp_server, agent_skill, agent_skill_binding,
};

/// 从 `src/shared/config/config.toml` 加载完整配置。
fn load_config() -> AppConfig {
    let path = format!(
        "{}/src/shared/config/config.toml",
        env!("CARGO_MANIFEST_DIR")
    );
    AppConfig::from_file(&path).expect("加载 config.toml 失败")
}

/// 插入一个启用的 agent 定义，返回 agent_id。
async fn insert_enabled_agent(db: &sea_orm::DatabaseConnection) -> i64 {
    let active = agent_def::ActiveModel {
        tenant_id: Set(0),
        owner_user_id: Set(1),
        name: Set("装配测试-agent".into()),
        description: Set("test".into()),
        system_prompt: Set("阶段一数据分析".into()),
        model_id: Set(1001),
        max_turns: Set(10),
        max_cost_usd: Set(1.0),
        enabled: Set(true),
        ..Default::default()
    };
    let res = agent_def::ActiveModel::insert(active, db).await.expect("插入 agent 失败");
    res.id
}

/// 插入一个启用的 skill，返回 skill_id。
async fn insert_enabled_skill(
    db: &sea_orm::DatabaseConnection,
    base_dir: &str,
) -> i64 {
    let active = agent_skill::ActiveModel {
        tenant_id: Set(0),
        name: Set("data-analysis".into()),
        description: Set("数据分析".into()),
        base_dir: Set(base_dir.into()),
        source: Set("tenant".into()),
        trust_level: Set("medium".into()),
        version: Set("0.0.0".into()),
        author: Set("tester".into()),
        enabled: Set(true),
        owner_user_id: Set(1),
        visibility: Set("tenant".into()),
        ..Default::default()
    };
    let res = agent_skill::ActiveModel::insert(active, db).await.expect("插入 skill 失败");
    res.id
}

/// 插入一个启用的 mcp server，返回 server id。
async fn insert_enabled_mcp(db: &sea_orm::DatabaseConnection) -> i64 {
    let active = agent_mcp_server::ActiveModel {
        tenant_id: Set(0),
        name: Set("example-mcp".into()),
        description: Set("示例服务".into()),
        endpoint: Set("http://127.0.0.1:1/mcp".into()),
        transport: Set("streamable_http".into()),
        auth_type: Set("none".into()),
        auth_secret: Set(None),
        enabled: Set(true),
        status: Set("unknown".into()),
        last_error: Set(None),
        last_synced_at: Set(None),
        owner_user_id: Set(1),
        visibility: Set("tenant".into()),
        ..Default::default()
    };
    let res = agent_mcp_server::ActiveModel::insert(active, db).await.expect("插入 mcp 失败");
    res.id
}

/// 绑定 skill / mcp 到 agent。
async fn bind(
    db: &sea_orm::DatabaseConnection,
    agent_id: i64,
    skill_id: i64,
    mcp_id: i64,
) {
    agent_skill_binding::ActiveModel {
        tenant_id: Set(0),
        agent_id: Set(agent_id),
        skill_id: Set(skill_id),
        ..Default::default()
    }
    .insert(db)
    .await
    .expect("绑定 skill 失败");
    agent_mcp_binding::ActiveModel {
        tenant_id: Set(0),
        agent_id: Set(agent_id),
        mcp_server_id: Set(mcp_id),
        ..Default::default()
    }
    .insert(db)
    .await
    .expect("绑定 mcp 失败");
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL，手动运行（表需已迁移 agent_definitions）"]
async fn resolve_def_启用agent完整返回绑定集() {
    crate::shared::models::base::init_snowflake(1, 1);
    let cfg = load_config();
    let db = connector::connect(&cfg.database).await.expect("数据库连接失败");
    let ws = temp_dir("resolve");
    let base_dir = ws.to_string_lossy().into_owned();

    let agent_id = insert_enabled_agent(&db).await;
    let skill_id = insert_enabled_skill(&db, &base_dir).await;
    let mcp_id = insert_enabled_mcp(&db).await;
    bind(&db, agent_id, skill_id, mcp_id).await;

    let def = agentdef::resolve_def(&db, agent_id)
        .await
        .expect("resolve_def 失败")
        .expect("启用 agent 应返回 Some");

    assert_eq!(def.meta.id.0, agent_id);
    assert_eq!(def.meta.max_turns, 10);
    assert_eq!(def.skills.len(), 1, "应返回绑定的 skill");
    assert_eq!(def.skills[0].name, "data-analysis");
    assert_eq!(def.mcps.len(), 1, "应返回绑定的 mcp");

    // 清理
    let _ = agent_skill_binding::Entity::delete_many()
        .filter(agent_skill_binding::Column::AgentId.eq(agent_id))
        .exec(&db)
        .await;
    let _ = agent_mcp_binding::Entity::delete_many()
        .filter(agent_mcp_binding::Column::AgentId.eq(agent_id))
        .exec(&db)
        .await;
    let _ = agent_def::Entity::delete_many()
        .filter(agent_def::Column::Id.eq(agent_id))
        .exec(&db)
        .await;
    let _ = agent_skill::Entity::delete_many()
        .filter(agent_skill::Column::Id.eq(skill_id))
        .exec(&db)
        .await;
    let _ = agent_mcp_server::Entity::delete_many()
        .filter(agent_mcp_server::Column::Id.eq(mcp_id))
        .exec(&db)
        .await;
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL，手动运行（表需已迁移 agent_definitions）"]
async fn resolve_def_禁用agent返回空() {
    crate::shared::models::base::init_snowflake(1, 1);
    let cfg = load_config();
    let db = connector::connect(&cfg.database).await.expect("数据库连接失败");

    let active = agent_def::ActiveModel {
        tenant_id: Set(0),
        owner_user_id: Set(1),
        name: Set("禁用-agent".into()),
        description: Set("test".into()),
        system_prompt: Set("x".into()),
        model_id: Set(1001),
        max_turns: Set(0),
        max_cost_usd: Set(0.0),
        enabled: Set(false),
        ..Default::default()
    };
    let res = agent_def::ActiveModel::insert(active, &db).await.expect("插入禁用 agent 失败");
    let agent_id = res.id;

    let def = agentdef::resolve_def(&db, agent_id).await.expect("resolve_def 失败");
    assert!(def.is_none(), "禁用 agent 装配应降级为 None（无绑定）");

    let _ = agent_def::Entity::delete_many()
        .filter(agent_def::Column::Id.eq(agent_id))
        .exec(&db)
        .await;
}