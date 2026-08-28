//! LLM 运行时模型解析器（plan 24 步骤 5，ADR-033）
//!
//! 将 `model_id`（含 `is_default` 兜底）解析为运行时 [`crate::agent::provider::ResolvedLlmEndpoint`]：
//! 联表 `llm_models` ⋈ `llm_providers`，用 RSA 私钥解密 api-key，产出的端点供
//! provider 构造（`build_provider_from_endpoint`，步骤 6）。
//!
//! 职责单一：本模块只做「model_id → 端点」的数据获取与解密，不参与装配决策
//! （选哪个 model_id 由 `resolve_runtime_cfg` 在 agent/mod.rs 决定）。

use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use sea_orm::DatabaseConnection;

use crate::agent::provider::ResolvedLlmEndpoint;
use crate::shared::auth::rsa_decrypt_private;
use crate::shared::models::llm::llm_model::{self, Entity as LlmModelEntity};
use crate::shared::models::llm::llm_provider::{self, Entity as LlmProviderEntity};

/// 依据 model_id 解析 LLM 运行时端点（ADR-033 决策 5）
///
/// - `model_id = Some(id)`：查该模型 + join provider，解密 api_key。
///   * 命中联表成端点；未命中 / 软删 / provider 软删 → `Err`（用户显式选了它，不静默回退）
/// - `model_id = None`：查 `is_default = true` 的兜底模型；无默认模型 → `Err`（无兜底目标）
pub async fn resolve_llm_endpoint(
    db: &DatabaseConnection,
    model_id: Option<i64>,
    private_key_pem: &str,
    tls_insecure: bool,
) -> anyhow::Result<ResolvedLlmEndpoint> {
    // 1. 定位 llm_models 行（显式 id 或 is_default 兜底；均过滤软删）
    let model = match model_id {
        Some(id) => LlmModelEntity::find_by_id(id)
            .filter(llm_model::Column::DeletedAt.is_null())
            .one(db)
            .await?
            .ok_or_else(|| anyhow::anyhow!("model_id={id} 不存在或已删除，无法解析模型端点"))?,
        None => LlmModelEntity::find()
            .filter(llm_model::Column::IsDefault.eq(true))
            .filter(llm_model::Column::DeletedAt.is_null())
            .one(db)
            .await?
            .ok_or_else(|| anyhow::anyhow!("未指定 model，且无 is_default 默认模型可兜底"))?,
    };

    // 2. join provider（软删过滤；provider 缺失视为端点不可用）
    let provider = LlmProviderEntity::find_by_id(model.provider_id)
        .filter(llm_provider::Column::DeletedAt.is_null())
        .one(db)
        .await?
        .ok_or_else(|| {
            anyhow::anyhow!(
                "provider_id={} 不存在或已删除，无法解析模型端点",
                model.provider_id
            )
        })?;

    // 3. RSA 私钥解密 api-key（明文仅在本进程内存中短暂持有，不落日志）
    let api_key = rsa_decrypt_private(&provider.api_key_ciphertext, private_key_pem)
        .map_err(|e| anyhow::anyhow!("解密 provider({}) api-key 失败：{e}", provider.name))?;

    Ok(ResolvedLlmEndpoint {
        base_url: provider.base_url,
        provider: provider.provider,
        model: model.model_name,
        api_key,
        tls_insecure,
    })
}