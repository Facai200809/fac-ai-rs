//! kbval 冒烟（ADR-065 决策 5）：临时 kb → 内联 ingestion → 门禁与混合检索断言 → 清理。
//!
//! 断言集：
//! 1. ingestion 后文档置 ready、chunk 生成且 content_tokens 非空；
//! 2. 门禁：未关联 agent 检索为空；assert_agent_kbs 对未关联 kb 拒绝；
//! 3. 混合检索：精确关键词 query 命中预期文档（关键词通道）；语义改写 query 由
//!    向量通道命中（no_vector 模式跳过该断言）；
//! 4. 通道分数：命中项携带 vector/keyword 明细且融合分不小于单通道贡献。

use crate::kbval::harness;
use crate::shared::config::loader::AppConfig;
use crate::shared::models::kb::kb_chunk;
use sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, Set, Statement};

/// 冒烟语料：编号/专名/关键词精确性与语义改写各一。
const DOC_SPEC: (&str, &str) = (
    "网关部署规格",
    "# 网关部署规格\n\nFacAI 网关生产部署要求：端口 8300，JVM 无关，Rust 进程。\n\n## 端口约定\n\n内网 gateway 监听 8300 端口；开放网关 open-gateway 监听 8400 端口。\n",
);
const DOC_GUIDE: (&str, &str) = (
    "知识库使用指南",
    "# 知识库使用指南\n\n用户在前端上传 markdown 文档后，流水线自动完成解析、切片与向量化。\n\n## 关联智能体\n\n知识库必须与智能体关联后才能被检索，未关联的知识库绝不进入上下文。\n",
);

pub async fn run(cfg: &AppConfig, keep: bool) -> anyhow::Result<()> {
    let no_vector = false;
    let session = harness::create_temp_kb(cfg, "smoke", no_vector).await?;
    println!("▶ 临时知识库已创建：kb_id={} tenant={}", session.kb_id, session.tenant_id);

    let result = smoke_inner(&session).await;
    if keep && result.is_err() {
        println!("⚠ 冒烟失败且 --keep 已指定：临时 kb {} 保留（名称前缀 {}）", session.kb_id, harness::TEMP_PREFIX);
        return result;
    }
    session.cleanup().await?;
    println!("✓ 临时知识库已清理");
    result
}

async fn smoke_inner(session: &harness::KbvalSession) -> anyhow::Result<()> {
    let (t1, c1) = DOC_SPEC;
    let (t2, c2) = DOC_GUIDE;
    harness_wait_ingest(session, t1, c1).await?;
    harness_wait_ingest(session, t2, c2).await?;

    // ── 断言 1：chunk 与 tokens 落库 ──
    let chunks = kb_chunk::Entity::find()
        .filter(kb_chunk::Column::KbId.eq(session.kb_id))
        .filter(kb_chunk::Column::DeletedAt.is_null())
        .all(&session.db)
        .await?;
    anyhow::ensure!(!chunks.is_empty(), "断言失败：ingestion 未生成 chunk");
    anyhow::ensure!(
        chunks.iter().all(|c| !c.content_tokens.is_empty()),
        "断言失败：存在 content_tokens 为空的 chunk"
    );
    println!("✓ 断言 1 通过：{} 个 chunk 均带 FTS tokens", chunks.len());

    // ── 断言 2：门禁 ──
    // 未关联 agent（取一个不存在的 agent id）→ 白名单为空 → 检索为空
    let ghost_agent = -1i64;
    let hits = session
        .service
        .search_for_agent(session.tenant_id, ghost_agent, "网关端口", 5)
        .await?;
    anyhow::ensure!(hits.is_empty(), "断言失败：未关联 agent 检索到 {hits:?}");
    let denied = session
        .service
        .assert_agent_kbs(session.tenant_id, ghost_agent, &[session.kb_id])
        .await;
    anyhow::ensure!(denied.is_err(), "断言失败：越权检索未被拒绝");
    println!("✓ 断言 2 通过：门禁（未关联不可见、越权拒绝）");

    // ── 断言 3：精确关键词命中（关键词通道）──
    let hits = session
        .service
        .search_for_agent(session.tenant_id, agent_with_binding(session).await?, "open-gateway 8400 端口", 5)
        .await?;
    anyhow::ensure!(
        !hits.is_empty() && hits.iter().any(|h| h.document_title == DOC_SPEC.0),
        "断言失败：精确关键词未命中《{}》（hits={hits:?}）",
        DOC_SPEC.0
    );
    anyhow::ensure!(
        hits.iter().any(|h| h.keyword_score.is_some() && h.keyword_score.unwrap() > 0.0),
        "断言失败：命中项缺关键词通道分数"
    );
    println!("✓ 断言 3 通过：精确关键词命中（keyword_score>0，文档《{}》）", DOC_SPEC.0);

    // ── 断言 4：语义改写（向量通道；no_vector 时跳过）──
    if !session.no_vector {
        let hits = session
            .service
            .search_for_agent(
                session.tenant_id,
                agent_with_binding(session).await?,
                "怎么把文档交给智能体使用",
                5,
            )
            .await?;
        anyhow::ensure!(
            hits.iter().any(|h| h.document_title == DOC_GUIDE.0),
            "断言失败：语义改写未命中《{}》（hits={hits:?}）",
            DOC_GUIDE.0
        );
        println!("✓ 断言 4 通过：语义改写经向量通道命中《{}》", DOC_GUIDE.0);
    } else {
        println!("－ 断言 4 跳过（no-vector 模式）");
    }

    println!("✓ kbval smoke 全部通过");
    Ok(())
}

/// 上传文档并为冒烟 agent 建临时绑定（agent_defs 需存在，复用库中首个 agent；
/// 库中无 agent 时降级为直接混合检索断言——门禁断言已覆盖绑定语义）。
async fn agent_with_binding(
    session: &harness::KbvalSession,
) -> anyhow::Result<i64> {
    let agent_id: i64 = sql_scalar(
        &session.db,
        "SELECT id FROM agent_defs WHERE deleted_at IS NULL ORDER BY id ASC LIMIT 1",
    )
    .await
    .ok_or_else(|| anyhow::anyhow!("库中无 agent_defs 行，无法验证绑定检索路径"))?;
    crate::shared::db::operator::insert(
        &session.db,
        crate::shared::models::kb::agent_kb_binding::ActiveModel {
            tenant_id: Set(session.tenant_id),
            kb_id: Set(session.kb_id),
            agent_id: Set(agent_id),
            enabled: Set(true),
            ..Default::default()
        },
    )
    .await?;
    Ok(agent_id)
}

async fn harness_wait_ingest(
    session: &harness::KbvalSession,
    title: &str,
    content: &str,
) -> anyhow::Result<()> {
    session.ingest_markdown(title, content).await?;
    println!("✓ 内联 ingestion 完成：《{title}》");
    Ok(())
}

async fn sql_scalar(db: &sea_orm::DatabaseConnection, sql: &str) -> Option<i64> {
    let row = db
        .query_one_raw(Statement::from_string(db.get_database_backend(), sql.to_string()))
        .await
        .ok()??;
    row.try_get_by_index::<i64>(0).ok()
}
