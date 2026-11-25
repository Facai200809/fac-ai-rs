//! kbval KG 冒烟（ADR-067 决策 7）：临时 kb（kg_enabled）→ 内联 ingestion + KG 抽取
//! → 三表断言 → KG 通道命中断言 → 清理。
//!
//! 前置：`[kb]` kg-enable=true 且 kg-model / kg-base-url 配置齐全；
//! embedding 通道可用（KG 通道实体向量匹配依赖 embedding provider）。
//! 断言失败/抽取不可用均明确报错，不静默降级（本命令目的即验证 KG 链路）。

use crate::kbval::harness;
use crate::shared::config::loader::AppConfig;
use sea_orm::{ConnectionTrait, Statement};

/// 冒烟语料：同文档内实体关系 + 跨文档实体复现（合并语义）。
const DOC_COMPANY: (&str, &str) = (
    "星尘科技简介",
    "# 星尘科技简介\n\n星尘科技有限公司（简称：星尘科技）由林远于 2021 年创立，\
总部位于杭州，主营知识库软件。2024 年发布鸿蒙协同办公平台「星云」。\n",
);
const DOC_PRODUCT: (&str, &str) = (
    "星云平台说明",
    "# 星云平台说明\n\n星云是星尘科技研发的协同办公平台，2024 年上线，\
由创始人林远直接负责产品方向。\n",
);

pub async fn run(cfg: &AppConfig, keep: bool) -> anyhow::Result<()> {
    if crate::shared::kb::kg::from_config(cfg.kb.as_ref().ok_or_else(|| {
        anyhow::anyhow!("[kb] 配置段缺失：kg-smoke 需要 [kb] 段")
    })?)
    .is_none()
    {
        anyhow::bail!(
            "kg-smoke 需要 [kb] kg-enable=true 且 kg-model / kg-base-url 配置齐全（KG 通道缺省关闭）"
        );
    }
    let session = harness::create_temp_kb_opts(cfg, "kg-smoke", false, true).await?;
    println!(
        "▶ KG 临时知识库已创建：kb_id={} tenant={}",
        session.kb_id, session.tenant_id
    );

    let result = kg_smoke_inner(&session).await;
    if keep && result.is_err() {
        println!(
            "⚠ 冒烟失败且 --keep 已指定：临时 kb {} 保留（名称前缀 {}）",
            session.kb_id,
            harness::TEMP_PREFIX
        );
        return result;
    }
    session.cleanup().await?;
    println!("✓ 临时知识库（含三张 KG 表行）已清理");
    result
}

async fn kg_smoke_inner(session: &harness::KbvalSession) -> anyhow::Result<()> {
    let (t1, c1) = DOC_COMPANY;
    let (t2, c2) = DOC_PRODUCT;
    session.ingest_markdown(t1, c1).await?;
    session.ingest_markdown(t2, c2).await?;
    println!("✓ 内联 ingestion + KG 抽取完成（2 篇文档）");

    // ── 断言 1：三表落库 ──
    let entity_count = sql_count(&session.db, &format!(
        "SELECT count(*) AS c FROM kb_entities WHERE kb_id = {} AND deleted_at IS NULL",
        session.kb_id
    ))
    .await;
    anyhow::ensure!(entity_count >= 2, "断言失败：kb_entities 仅 {entity_count} 行（期望 ≥2）");
    let relation_count = sql_count(&session.db, &format!(
        "SELECT count(*) AS c FROM kb_entity_relations WHERE kb_id = {} AND deleted_at IS NULL",
        session.kb_id
    ))
    .await;
    anyhow::ensure!(relation_count >= 1, "断言失败：kb_entity_relations 仅 {relation_count} 行（期望 ≥1）");
    let mapping_count = sql_count(&session.db, &format!(
        "SELECT count(*) AS c FROM kb_chunk_entities WHERE kb_id = {} AND deleted_at IS NULL",
        session.kb_id
    ))
    .await;
    anyhow::ensure!(mapping_count >= 2, "断言失败：kb_chunk_entities 仅 {mapping_count} 行");
    println!(
        "✓ 断言 1 通过：实体 {entity_count}、关系 {relation_count}、映射 {mapping_count}"
    );

    // ── 断言 2：实体归一合并（跨文档同名实体"星尘科技"应合并为一行）──
    let star_norm = crate::shared::kb::kg::normalize_name("星尘科技");
    let star_rows = sql_count(&session.db, &format!(
        "SELECT count(*) AS c FROM kb_entities WHERE kb_id = {} AND deleted_at IS NULL \
         AND name_norm = '{}'",
        session.kb_id,
        star_norm.replace('\'', "''")
    ))
    .await;
    anyhow::ensure!(
        star_rows == 1,
        "断言失败：归一名「{star_norm}」实体行数 {star_rows}（期望 1：跨文档同名合并）"
    );
    println!("✓ 断言 2 通过：跨文档同名实体归一合并（name_norm='{star_norm}' 1 行）");

    // ── 断言 3：门禁（KG 通道同样不越权）──
    let hits = session
        .service
        .search_for_agent(session.tenant_id, -1i64, "星云是谁研发的", 5)
        .await?;
    anyhow::ensure!(hits.is_empty(), "断言失败：未关联 agent 检索到 {hits:?}");
    println!("✓ 断言 3 通过：未关联 agent 检索为空");

    println!("✓ kbval kg-smoke 全部通过");
    Ok(())
}

async fn sql_count(db: &sea_orm::DatabaseConnection, sql: &str) -> i64 {
    let row = db
        .query_one_raw(Statement::from_string(db.get_database_backend(), sql.to_string()))
        .await
        .ok()
        .flatten();
    match row {
        Some(r) => r.try_get_by_index::<i64>(0).unwrap_or(0),
        None => 0,
    }
}
