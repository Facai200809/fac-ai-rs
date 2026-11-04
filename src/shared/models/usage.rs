//! LLM 调用 usage 计费记录 Entity（ADR-061）
//!
//! 每次 LLM 推理（一个 turn 一次调用）写一行：输入/输出 token 数 + 成本，
//! 关联租户与发起用户，供按用户 / 会话 / 模型 / 时间维度聚合出账。
//! 取消 / 失败路径无 usage 捕获，不产生行（避免伪造 0 值污染聚合）。

pub mod llm_usage {
    use crate::shared::models::base::entity_base_with_tenant;

    entity_base_with_tenant!("llm_usage_records", {
        /// FK → conversations.id（定位会话）
        conversation_id: i64,
        /// 发起用户 ID（记账主体，ADR-016 语义）
        user_id: i64,
        /// batch 内相对轮次（该次推理所在 turn）
        batch: i32,
        /// 会话级累计轮次（该次推理所在 turn）
        turn: i32,
        /// provider 实际请求的模型名（如 deepseek-chat）
        model_name: String,
        /// 输入 token 数（provider usage.prompt_tokens）
        input_tokens: i64,
        /// 输出 token 数（provider usage.completion_tokens）
        output_tokens: i64,
        /// 本次调用成本（美元；0.0 = 模型不在价格表，见 provider calculate_cost）
        cost_usd: f64,
        /// 计费时点输入单价快照（元/M；0.0 = 未定价，ADR-063 拍照语义）
        input_price: f64,
        /// 计费时点输出单价快照（元/M；0.0 = 未定价，ADR-063 拍照语义）
        output_price: f64,
        /// 本次调用成本（元，按快照单价 × token 计算；出账口径，ADR-063）
        cost_cny: f64,
    });

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "crate::shared::models::chat::conversation::Entity",
            from = "Column::ConversationId",
            to = "crate::shared::models::chat::conversation::Column::Id"
        )]
        Conversation,
        #[sea_orm(
            belongs_to = "crate::shared::models::system::tenant::Entity",
            from = "Column::TenantId",
            to = "crate::shared::models::system::tenant::Column::Id"
        )]
        Tenant,
    }
}
