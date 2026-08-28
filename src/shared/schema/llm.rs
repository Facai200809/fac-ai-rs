//! LLM 资源共享类型（plan 24 步骤 3，ADR-033）。
//!
//! 纯数据结构 / 无 IO。超管详读写操作与登录用户精简列表共用此处 DTO，
//! 避免在应用层再造平行结构。

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::shared::schema::model_dto;

/// 提供方 DTO（超管读写用；响应不含 api-key 明文）。
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ProviderMeta {
    #[serde(serialize_with = "crate::shared::schema::serde_helpers::serialize_snowflake_id")]
    #[schema(value_type = String)]
    pub id: i64,
    pub name: String,
    pub base_url: String,
    /// provider 适配名
    pub provider: String,
}

/// 创建提供方请求体（api-key 为明文，仅入参；落库前用 RSA 公钥加密）。
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CreateProviderRequest {
    pub name: String,
    pub base_url: String,
    pub provider: String,
    /// api-key 明文，gateway 侧加密后落库
    pub api_key: String,
}

/// 更新提供方请求体（全字段可选，更新传入的非空字段）。
#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
pub struct UpdateProviderRequest {
    pub name: Option<String>,
    pub base_url: Option<String>,
    pub provider: Option<String>,
    /// api-key 明文（提供时重新加密落库；None = 不更新密钥）
    pub api_key: Option<String>,
}

/// 模型 DTO（超管读写用）。
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ModelMeta {
    #[serde(serialize_with = "crate::shared::schema::serde_helpers::serialize_snowflake_id")]
    #[schema(value_type = String)]
    pub id: i64,
    pub model_name: String,
    #[serde(serialize_with = "crate::shared::schema::serde_helpers::serialize_snowflake_id")]
    #[schema(value_type = String)]
    pub provider_id: i64,
    /// 全局默认兜底模型标记
    pub is_default: bool,
}

/// 创建模型请求体。
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CreateModelRequest {
    pub model_name: String,
    /// provider 雪花 ID（前端按字符串回传）
    #[serde(deserialize_with = "crate::shared::schema::serde_helpers::deserialize_snowflake_id")]
    pub provider_id: i64,
}

/// 更新模型请求体（全字段可选）。
#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
pub struct UpdateModelRequest {
    pub model_name: Option<String>,
    /// provider 雪花 ID（可空，前端按字符串回传）
    #[serde(
        default,
        deserialize_with = "crate::shared::schema::serde_helpers::deserialize_opt_snowflake_id"
    )]
    pub provider_id: Option<i64>,
}

/// 登录用户可见的精简模型项（ADR-033 决策 4：仅三字段，供前端模型选择控件）。
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ModelOption {
    #[serde(serialize_with = "crate::shared::schema::serde_helpers::serialize_snowflake_id")]
    #[schema(value_type = String)]
    pub model_id: i64,
    pub model_name: String,
    pub provider_name: String,
}

model_dto!(
    ProviderMeta,
    crate::shared::models::llm::llm_provider::Model,
    { id, name, base_url, provider }
);
model_dto!(
    ModelMeta,
    crate::shared::models::llm::llm_model::Model,
    { id, model_name, provider_id, is_default }
);