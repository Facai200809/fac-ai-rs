//! 知识库服务层封装（ADR-064 决策 6，门禁第 2 层）。
//!
//! 所有面向 agent 的检索必须经 `KbService`：以 `agent_kb_bindings` 为唯一
//! 白名单事实源，不信任调用方传入的 kb_id；越权访问拒绝并记录告警日志。

use sea_orm::{ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter};

use crate::shared::models::kb::agent_kb_binding;
use crate::shared::kb::retrieval::{
    rrf_fuse, KeywordRetrievalStage, RetrievalStage, SearchHit, RRF_K,
};
use crate::shared::kb::rerank::RerankProvider;

/// 知识库服务：门禁 + 检索入口。
///
/// 检索侧 provider 解析与 worker 同源（ADR-064 修订）：知识库绑定模型库模型时，
/// 按绑定模型（RSA 解密 provider api-key）构造检索 embedding；未绑定时回退
/// `[kb]` 内联 provider（`stage`）。
/// 二期（ADR-065）：每 kb 双通道召回（向量 + 关键词 FTS）→ RRF 融合；
/// 配置启用 rerank 时对融合候选精排，失败降级 RRF 序（检索不因精排失败而失败）。
pub struct KbService {
    pub db: DatabaseConnection,
    /// 回退 stage：`[kb]` 配置段内联 provider（知识库未绑定模型库模型时使用）
    pub stage: std::sync::Arc<dyn RetrievalStage>,
    kb_cfg: crate::shared::config::loader::KbConfig,
    private_key_pem: Option<String>,
    /// rerank provider（rerank-enable=false 或未配置 → None/Noop，仅 RRF 序）
    reranker: Option<std::sync::Arc<dyn RerankProvider>>,
    /// KG 查询关键词提取器（ADR-067：`[kb] kg-enable` + 模型配置齐全才 Some）
    kg_rewriter: Option<std::sync::Arc<dyn crate::shared::kb::kg::KgQueryRewriter>>,
    /// 回退 embedding provider（KG 通道在未绑定模型库的知识库上复用）
    fallback_provider: Option<std::sync::Arc<dyn crate::shared::kb::embedding::EmbeddingProvider>>,
}

impl KbService {
    /// 当前服务 embedding provider 的向量维度（知识库未绑定模型库模型时，
    /// 回退 `[kb]` 内联 provider 的维度作为 kb.embedding_dim 缺省值）。
    pub fn provider_dim(&self) -> u32 {
        self.stage.dim()
    }

    /// agent 可检索的知识库白名单（仅 enabled 且未软删的 binding）。
    pub async fn allowed_kb_ids(
        &self,
        tenant_id: i64,
        agent_id: i64,
    ) -> anyhow::Result<Vec<i64>> {
        let rows = agent_kb_binding::Entity::find()
            .filter(agent_kb_binding::Column::TenantId.eq(tenant_id))
            .filter(agent_kb_binding::Column::AgentId.eq(agent_id))
            .filter(agent_kb_binding::Column::Enabled.eq(true))
            .all(&self.db)
            .await?;
        let mut ids: Vec<i64> = rows.into_iter().map(|r| r.kb_id).collect();
        ids.sort_unstable();
        ids.dedup();
        Ok(ids)
    }

    /// 校验调用方传入的 kb_ids ⊆ 白名单，返回通过校验的子集。
    ///
    /// 越权（传入了未关联/未启用的 kb_id）→ Err + warn 告警日志。
    pub async fn assert_agent_kbs(
        &self,
        tenant_id: i64,
        agent_id: i64,
        kb_ids: &[i64],
    ) -> anyhow::Result<Vec<i64>> {
        let allowed = self.allowed_kb_ids(tenant_id, agent_id).await?;
        let violation: Vec<i64> = kb_ids
            .iter()
            .filter(|id| !allowed.contains(id))
            .copied()
            .collect();
        if !violation.is_empty() {
            tracing::warn!(
                tenant_id,
                agent_id,
                violated_kb_ids = ?violation,
                "KB 门禁告警：请求检索未关联的知识库，已拒绝"
            );
            anyhow::bail!("KB 门禁拒绝：知识库 {violation:?} 未与当前 agent 关联或未启用");
        }
        Ok(kb_ids.to_vec())
    }

    /// agent 视角检索（门禁第 2 层总入口）：
    /// 白名单恒从 DB 读取，调用方无法指定或扩大检索范围。
    ///
    /// 二期（ADR-065）：按知识库逐个解析 embedding provider，双通道召回
    /// （向量 + 关键词 FTS，各 recall_n 条）→ RRF 融合 → 跨库合并截断 top_k；
    /// 配置启用 rerank 时对最终候选精排。单库解析/单通道失败降级不拖垮整体。
    pub async fn search_for_agent(
        &self,
        tenant_id: i64,
        agent_id: i64,
        query: &str,
        top_k: usize,
    ) -> anyhow::Result<Vec<SearchHit>> {
        let kb_ids = self.allowed_kb_ids(tenant_id, agent_id).await?;
        if kb_ids.is_empty() {
            return Ok(Vec::new());
        }
        let kbs = crate::shared::models::kb::kb::Entity::find()
            .filter(crate::shared::models::kb::kb::Column::Id.is_in(kb_ids.clone()))
            .filter(crate::shared::models::kb::kb::Column::DeletedAt.is_null())
            .all(&self.db)
            .await?;
        let recall_n = self.kb_cfg.recall_n.max(top_k).max(10);
        let mut hits: Vec<SearchHit> = Vec::new();
        for kb_row in kbs {
            match self.hybrid_search_kb(&kb_row, tenant_id, query, recall_n, top_k).await {
                Ok(mut h) => hits.append(&mut h),
                Err(e) => {
                    tracing::warn!(kb_id = kb_row.id, error = %e, "kb_search 跳过：检索失败");
                }
            }
        }
        // 跨库排序（rerank 已在单库内应用，跨库按最终分归并）
        hits.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
        hits.truncate(top_k);
        Ok(hits)
    }

    /// 单知识库混合检索（ADR-065 决策 1/3）：
    /// 向量 + 关键词双通道各召回 recall_n → RRF(k=60) 融合 → 可选 rerank 精排取 top_k。
    ///
    /// 降级语义：向量通道不可用（provider 解析/调用失败）→ 仅关键词通道 + warn；
    /// rerank 失败 → 保持 RRF 序 + warn。检索永不因精排失败而失败。
    pub async fn hybrid_search_kb(
        &self,
        kb_row: &crate::shared::models::kb::kb::Model,
        tenant_id: i64,
        query: &str,
        recall_n: usize,
        top_k: usize,
    ) -> anyhow::Result<Vec<SearchHit>> {
        let vector_stage = if kb_row.embedding_model_id.is_some() {
            match crate::shared::kb::embedding::resolve_provider(
                &self.db,
                kb_row.embedding_model_id,
                &self.kb_cfg,
                self.private_key_pem.as_deref(),
            )
            .await
            {
                Ok(p) => Some(std::sync::Arc::new(
                    crate::shared::kb::retrieval::VectorRetrievalStage { provider: p },
                ) as std::sync::Arc<dyn RetrievalStage>),
                Err(e) => {
                    tracing::warn!(
                        kb_id = kb_row.id,
                        error = %e,
                        "混合检索降级：向量通道 provider 解析失败，仅关键词通道"
                    );
                    None
                }
            }
        } else {
            Some(self.stage.clone())
        };

        let req = crate::shared::kb::retrieval::SearchRequest {
            tenant_id,
            kb_ids: vec![kb_row.id],
            query: query.to_string(),
            top_k: recall_n,
        };

        // 关键词通道（无外部依赖，恒可用）
        let mut channels: Vec<Vec<SearchHit>> = Vec::with_capacity(2);
        match KeywordRetrievalStage.search(&self.db, &req).await {
            Ok(h) => channels.push(h),
            Err(e) => tracing::warn!(kb_id = kb_row.id, error = %e, "关键词通道检索失败"),
        }
        // 向量通道
        if let Some(stage) = vector_stage {
            match stage.search(&self.db, &req).await {
                Ok(h) => channels.push(h),
                Err(e) => {
                    tracing::warn!(kb_id = kb_row.id, error = %e, "向量通道检索失败");
                }
            }
        }
        // KG 通道（ADR-067）：kb 级开启 + 配置齐全 + embedding provider 可用才参与；
        // 任一失败降级（warn + 跳过），不影响其余通道（纯增强，降级零差异）
        if kb_row.kg_enabled {
            if let Some(rewriter) = &self.kg_rewriter {
                let kg_provider = self.kg_embedding_provider(kb_row).await;
                if let Some(provider) = kg_provider {
                    let kg_stage = crate::shared::kb::retrieval::KgRetrievalStage {
                        rewriter: rewriter.clone(),
                        provider,
                    };
                    match kg_stage.search(&self.db, &req).await {
                        Ok(h) => channels.push(h),
                        Err(e) => {
                            tracing::warn!(kb_id = kb_row.id, error = %e, "KG 通道检索失败，降级");
                        }
                    }
                }
            }
        }
        if channels.is_empty() {
            return Ok(Vec::new());
        }

        let mut hits = rrf_fuse(&channels, RRF_K);
        // 可选 rerank 精排（ADR-065 决策 3）：失败降级 RRF 序
        if let Some(reranker) = &self.reranker {
            let candidates: Vec<String> = hits.iter().map(|h| h.content.clone()).collect();
            match reranker.rerank(query, &candidates, top_k).await {
                Ok(reranked) if !reranked.is_empty() => {
                    let reranked_hits: Vec<SearchHit> = reranked
                        .into_iter()
                        .filter_map(|r| {
                            hits.get_mut(r.index).map(|hit| {
                                hit.score = f64::from(r.score);
                                hit.rerank_score = Some(f64::from(r.score));
                                hit.clone()
                            })
                        })
                        .collect();
                    if !reranked_hits.is_empty() {
                        hits = reranked_hits;
                    }
                }
                Ok(_) => {}
                Err(e) => {
                    tracing::warn!(kb_id = kb_row.id, error = %e, "rerank 失败，降级 RRF 序");
                }
            }
        }
        hits.truncate(top_k);
        Ok(hits)
    }

    /// KG 通道的 embedding provider（与向量通道同源解析）：
    /// 绑定模型库模型 → resolve_provider；未绑定 → `[kb]` 内联回退 provider。
    /// 解析失败 → None（KG 通道跳过，warn）。
    async fn kg_embedding_provider(
        &self,
        kb_row: &crate::shared::models::kb::kb::Model,
    ) -> Option<std::sync::Arc<dyn crate::shared::kb::embedding::EmbeddingProvider>> {
        if kb_row.embedding_model_id.is_some() {
            match crate::shared::kb::embedding::resolve_provider(
                &self.db,
                kb_row.embedding_model_id,
                &self.kb_cfg,
                self.private_key_pem.as_deref(),
            )
            .await
            {
                Ok(p) => Some(p),
                Err(e) => {
                    tracing::warn!(kb_id = kb_row.id, error = %e, "KG 通道 embedding 解析失败，降级");
                    None
                }
            }
        } else {
            self.fallback_provider.clone()
        }
    }
}

/// 从配置构建 KbService（provider + 向量检索 stage + 可选 rerank provider）。
pub fn build_service(
    db: DatabaseConnection,
    provider: std::sync::Arc<dyn crate::shared::kb::embedding::EmbeddingProvider>,
    kb_cfg: crate::shared::config::loader::KbConfig,
    private_key_pem: Option<String>,
) -> anyhow::Result<KbService> {
    let reranker: Option<std::sync::Arc<dyn crate::shared::kb::rerank::RerankProvider>> =
        if kb_cfg.rerank_enable
            && !kb_cfg.rerank_base_url.trim().is_empty()
            && !kb_cfg.rerank_model.trim().is_empty()
        {
            Some(std::sync::Arc::new(crate::shared::kb::rerank::HttpRerankProvider {
                base_url: kb_cfg.rerank_base_url.clone(),
                api_key: kb_cfg.rerank_api_key.clone(),
                model: kb_cfg.rerank_model.clone(),
                client: reqwest::Client::new(),
            }))
        } else {
            None
        };
    Ok(KbService {
        db,
        stage: std::sync::Arc::new(crate::shared::kb::retrieval::VectorRetrievalStage {
            provider: provider.clone(),
        }),
        kb_cfg: kb_cfg.clone(),
        private_key_pem,
        reranker,
        kg_rewriter: crate::shared::kb::kg::from_config(&kb_cfg)
            .map(|c| std::sync::Arc::new(c) as std::sync::Arc<dyn crate::shared::kb::kg::KgQueryRewriter>),
        fallback_provider: Some(provider),
    })
}

/// 以给定向量 stage 构建 KbService（kbval 验证模块专用：`--no-vector` 时注入
/// 恒空 stage，混合检索自动退化为仅关键词通道；ADR-065 决策 5）。
///
/// 本路径不装配 KG 通道（kbval 既有评测语义保持二期口径；KG 评测走 kg-smoke
/// 与 eval `--kg` 显式开关）。
pub fn build_service_with_stage(
    db: DatabaseConnection,
    stage: std::sync::Arc<dyn RetrievalStage>,
    kb_cfg: crate::shared::config::loader::KbConfig,
    private_key_pem: Option<String>,
) -> anyhow::Result<KbService> {
    Ok(KbService {
        db,
        stage,
        kb_cfg,
        private_key_pem,
        reranker: None,
        kg_rewriter: None,
        fallback_provider: None,
    })
}
