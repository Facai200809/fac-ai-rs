//! kbval 数据集评测（ADR-065 决策 5）：语料 → 内联 ingestion → 生产检索路径 →
//! Recall@K / MRR@K / nDCG@K（宏平均）。

use crate::kbval::dataset::{load_dataset, CorpusDoc, QueryCase};
use crate::kbval::harness;
use crate::kbval::metrics::{mrr_at_k, ndcg_at_k, recall_at_k};
use crate::shared::config::loader::AppConfig;
use sea_orm::{ConnectionTrait, Set, Statement};

pub async fn run(
    cfg: &AppConfig,
    dataset_path: &str,
    top_k: usize,
    no_vector: bool,
    kg: bool,
    limit: Option<usize>,
    keep: bool,
) -> anyhow::Result<()> {
    let path = std::path::Path::new(dataset_path);
    let ds = load_dataset(path)?;
    let queries: Vec<QueryCase> = match limit {
        Some(n) => ds.queries.into_iter().take(n).collect(),
        None => ds.queries,
    };
    println!(
        "▶ 数据集 {}：语料 {} 篇 / 评测 query {} 条（top_k={top_k}, no_vector={no_vector}, kg={kg}）",
        dataset_path,
        ds.corpus.len(),
        queries.len()
    );

    let session = harness::create_temp_kb_opts(cfg, "eval", no_vector, kg).await?;
    let result = eval_inner(&session, &ds.corpus, &queries, top_k).await;
    match (&result, keep) {
        (Err(_), true) => {
            println!("⚠ 评测失败且 --keep 已指定：临时 kb {} 保留", session.kb_id);
            return result;
        }
        _ => {
            session.cleanup().await?;
            println!("✓ 临时知识库已清理");
            result
        }
    }
}

async fn eval_inner(
    session: &harness::KbvalSession,
    corpus: &[CorpusDoc],
    queries: &[QueryCase],
    top_k: usize,
) -> anyhow::Result<()> {
    // 1. 语料入库（每篇一文档，title 即知识单元锚）
    let total = corpus.len();
    for (i, doc) in corpus.iter().enumerate() {
        session.ingest_markdown(&doc.title, &doc.content).await?;
        if (i + 1) % 50 == 0 || i + 1 == total {
            println!("  ingest {}/{}", i + 1, total);
        }
    }

    // 2. 逐 query 跑生产检索路径（KbService.search_for_agent；kbval 临时 kb 已
    //    与 eval agent 建绑定，见 agent_with_binding）——与线上 kb_search 同一函数。
    let agent_id = agent_with_binding(session).await?;
    let mut recalls = Vec::new();
    let mut mrrs = Vec::new();
    let mut ndcgs = Vec::new();
    let mut per_query = Vec::new();
    for q in queries {
        let hits = session
            .service
            .search_for_agent(session.tenant_id, agent_id, &q.query, top_k)
            .await?;
        let relevant: std::collections::HashSet<&str> = q
            .relevant_titles
            .iter()
            .map(|s| s.as_str())
            .collect();
        let ranked_relevant: Vec<bool> = hits
            .iter()
            .map(|h| relevant.contains(h.document_title.as_str()))
            .collect();
        let gains: Vec<f64> = ranked_relevant
            .iter()
            .map(|r| if *r { 1.0 } else { 0.0 })
            .collect();
        let recall = recall_at_k(&ranked_relevant, top_k);
        let mrr = mrr_at_k(&ranked_relevant, top_k);
        let ndcg = ndcg_at_k(&gains, top_k);
        recalls.push(recall);
        mrrs.push(mrr);
        ndcgs.push(ndcg);
        per_query.push((q.query.clone(), recall, mrr, ndcg));
    }

    // 3. 汇总输出（宏平均）
    let avg = |v: &[f64]| v.iter().sum::<f64>() / v.len().max(1) as f64;
    println!("\n═══ 评测结果（{} query，K={top_k}）═══", per_query.len());
    println!("Recall@{top_k}:  {:.4}", avg(&recalls));
    println!("MRR@{top_k}:     {:.4}", avg(&mrrs));
    println!("nDCG@{top_k}:    {:.4}", avg(&ndcgs));
    println!("\n逐 query 明细：");
    for (q, r, m, n) in &per_query {
        println!("  R={r:.2} MRR={m:.2} nDCG={n:.2}  {q}");
    }
    Ok(())
}

/// 为 eval agent 建临时绑定（复用库中首个 agent；无 agent → 明确报错）。
async fn agent_with_binding(session: &harness::KbvalSession) -> anyhow::Result<i64> {
    let agent_id: i64 = sql_scalar(
        &session.db,
        "SELECT id FROM agent_defs WHERE deleted_at IS NULL ORDER BY id ASC LIMIT 1",
    )
    .await
    .ok_or_else(|| anyhow::anyhow!("库中无 agent_defs 行：评测需一个 agent 以走完整门禁检索路径"))?;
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

async fn sql_scalar(db: &sea_orm::DatabaseConnection, sql: &str) -> Option<i64> {
    let row = db
        .query_one_raw(Statement::from_string(db.get_database_backend(), sql.to_string()))
        .await
        .ok()??;
    row.try_get_by_index::<i64>(0).ok()
}
