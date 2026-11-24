//! 检索评测指标（ADR-065 决策 5）：纯函数，宏平均由调用方逐 query 聚合。
//!
//! 指标口径与 BEIR 默认一致：二值标注下 Recall@K / MRR@K / nDCG@K。

/// Recall@K：命中相关项数 / 相关项总数（0 相关项 → 0.0）。
pub fn recall_at_k(ranked_relevant: &[bool], k: usize) -> f64 {
    if ranked_relevant.is_empty() {
        return 0.0;
    }
    let total_relevant = ranked_relevant.iter().filter(|r| **r).count();
    if total_relevant == 0 {
        return 0.0;
    }
    let hits = ranked_relevant.iter().take(k).filter(|r| **r).count();
    hits as f64 / total_relevant as f64
}

/// MRR@K：第一条命中的排名倒数（未命中 → 0）。
pub fn mrr_at_k(ranked_relevant: &[bool], k: usize) -> f64 {
    ranked_relevant
        .iter()
        .take(k)
        .enumerate()
        .find_map(|(i, r)| r.then(|| 1.0 / (i as f64 + 1.0)))
        .unwrap_or(0.0)
}

/// nDCG@K：DCG/IDCG（graded gains 数组；二值标注传 0/1 数组）。
pub fn ndcg_at_k(gains: &[f64], k: usize) -> f64 {
    let dcg: f64 = gains
        .iter()
        .take(k)
        .enumerate()
        .map(|(i, g)| g / (i as f64 + 2.0).log2())
        .sum();
    let mut ideal = gains.to_vec();
    ideal.sort_by(|a, b| b.partial_cmp(a).unwrap_or(std::cmp::Ordering::Equal));
    let idcg: f64 = ideal
        .iter()
        .take(k)
        .enumerate()
        .map(|(i, g)| g / (i as f64 + 2.0).log2())
        .sum();
    if idcg <= 0.0 {
        0.0
    } else {
        dcg / idcg
    }
}
