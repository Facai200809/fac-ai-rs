//! LLM 资源表 Entity（plan 24 步骤 3，ADR-033）
//!
//! 承载多 LLM 源（`llm_providers`）与模型定义（`llm_models`）。
//! - `llm_providers.api_key_ciphertext` 只存 RSA 公钥加密后的 base64 密文，绝不存明文。
//! - `llm_models.is_default` 标记全局默认兜底模型（ADR-033 决策 6）。

pub mod llm_provider {
    use crate::shared::models::base::entity_base_with_tenant;

    entity_base_with_tenant!("llm_providers", {
        /// 提供方名称（如 DeepSeek / OpenAI）
        name: String,
        /// 服务 base_url
        base_url: String,
        /// provider 适配名（openai/deepseek/anthropic/gemini/ollama）
        provider: String,
        /// RSA 公钥加密后的 api-key 密文（base64；绝不存明文）
        api_key_ciphertext: String,
    });

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "crate::shared::models::system::tenant::Entity",
            from = "Column::TenantId",
            to = "crate::shared::models::system::tenant::Column::Id"
        )]
        Tenant,
    }
}

pub mod llm_model {
    use crate::shared::models::base::entity_base_with_tenant;

    entity_base_with_tenant!("llm_models", {
        /// 模型名（如 deepseek-chat）
        model_name: String,
        /// FK → llm_providers.id
        provider_id: i64,
        /// 全局默认兜底模型标记（同一时刻至多 true 一条，由应用层事务保证）
        is_default: bool,
        /// 输入单价（元/M：每百万输入 token 的人民币单价；0.0 = 未定价，ADR-063）
        input_price: f64,
        /// 输出单价（元/M：每百万输出 token 的人民币单价；0.0 = 未定价，ADR-063）
        output_price: f64,
        /// embedding 向量维度标注（仅 embedding 用途模型需要；一期要求 = 1024，
        /// 与 kb_chunks.embedding 列维度一致，ADR-064 修订）；chat 模型为 NULL
        embedding_dim: Option<i32>,
    });

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "crate::shared::models::system::tenant::Entity",
            from = "Column::TenantId",
            to = "crate::shared::models::system::tenant::Column::Id"
        )]
        Tenant,
        #[sea_orm(
            belongs_to = "crate::shared::models::llm::llm_provider::Entity",
            from = "Column::ProviderId",
            to = "crate::shared::models::llm::llm_provider::Column::Id"
        )]
        Provider,
    }
}