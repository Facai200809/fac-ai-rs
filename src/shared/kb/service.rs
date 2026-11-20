//! 知识库服务层封装（ADR-064 决策 6，门禁第 2 层）。
//!
//! 所有面向 agent 的检索必须经 `KbService`：以 `agent_kb_bindings` 为唯一
//! 白名单事实源，不信任调用方传入的 kb_id；越权访问拒绝并记录告警日志。

use sea_orm::{ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter};

use crate::shared::models::kb::agent_kb_binding;
use crate::shared::kb::retrieval::{RetrievalStage, SearchHit};

/// 知识库服务：门禁 + 检索入口。
///
/// 检索侧 provider 解析与 worker 同源（ADR-064 修订）：知识库绑定模型库模型时，
/// 按绑定模型（RSA 解密 provider api-key）构造检索 embedding；未绑定时回退
/// `[kb]` 内联 provider（`stage`）。
pub struct KbService {
    pub db: DatabaseConnection,
    /// 回退 stage：`[kb]` 配置段内联 provider（知识库未绑定模型库模型时使用）
    pub stage: std::sync::Arc<dyn RetrievalStage>,
    kb_cfg: crate::shared::config::loader::KbConfig,
    private_key_pem: Option<String>,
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
    /// 按知识库逐个解析 embedding provider（与 worker ingestion 同源）：
    /// 绑定模型库模型 → 用该模型检索；未绑定 → `[kb]` 内联 provider。
    /// 单个知识库解析失败只跳过该库（warn），不拖垮整个检索。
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
        let mut hits: Vec<SearchHit> = Vec::new();
        for kb_row in kbs {
            let stage = if kb_row.embedding_model_id.is_some() {
                match crate::shared::kb::embedding::resolve_provider(
                    &self.db,
                    kb_row.embedding_model_id,
                    &self.kb_cfg,
                    self.private_key_pem.as_deref(),
                )
                .await
                {
                    Ok(p) => std::sync::Arc::new(
                        crate::shared::kb::retrieval::VectorRetrievalStage { provider: p },
                    )
                        as std::sync::Arc<dyn RetrievalStage>,
                    Err(e) => {
                        tracing::warn!(
                            kb_id = kb_row.id,
                            error = %e,
                            "kb_search 跳过：知识库绑定模型解析失败"
                        );
                        continue;
                    }
                }
            } else {
                self.stage.clone()
            };
            let req = crate::shared::kb::retrieval::SearchRequest {
                tenant_id,
                kb_ids: vec![kb_row.id],
                query: query.to_string(),
                top_k,
            };
            match stage.search(&self.db, &req).await {
                Ok(mut h) => hits.append(&mut h),
                Err(e) => {
                    tracing::warn!(kb_id = kb_row.id, error = %e, "kb_search 跳过：检索失败");
                }
            }
        }
        hits.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
        hits.truncate(top_k);
        Ok(hits)
    }
}

/// 从配置构建 KbService（provider + 向量检索 stage）。
pub fn build_service(
    db: DatabaseConnection,
    provider: std::sync::Arc<dyn crate::shared::kb::embedding::EmbeddingProvider>,
    kb_cfg: crate::shared::config::loader::KbConfig,
    private_key_pem: Option<String>,
) -> anyhow::Result<KbService> {
    Ok(KbService {
        db,
        stage: std::sync::Arc::new(crate::shared::kb::retrieval::VectorRetrievalStage { provider }),
        kb_cfg,
        private_key_pem,
    })
}
