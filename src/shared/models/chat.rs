pub mod conversation {
    // 对话表
    use crate::shared::models::base::entity_base_with_tenant;

    entity_base_with_tenant!("chat_conversations", {
        user_id: i64,
        title: String,
        /// 绑定的 model_id（ADR-033 决策 5；NULL = 未显式绑定，走 llm_models.is_default 兜底）
        model_id: Option<i64>,
        system_prompt: Option<String>,
        status: String,
        max_turns: i32,
        max_cost_cny: f64,
        total_turns: i32,
        total_cost_cny: f64,
        /// 会话级产物索引（jsonb，数组元素 = {path, suffix, size}，对齐 artifact 事件
        /// 字段；默认空数组；write_file 完整成功追加，ADR-028 决策 5 修订）
        artifacts: Json,
        /// 绑定到的 agent 定义（ADR-031）：None = 未绑定，保持现状行为
        agent_id: Option<i64>,
    });

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "crate::shared::models::system::user::Entity",
            from = "Column::UserId",
            to = "crate::shared::models::system::user::Column::Id"
        )]
        User,
        #[sea_orm(
            belongs_to = "crate::shared::models::system::tenant::Entity",
            from = "Column::TenantId",
            to = "crate::shared::models::system::tenant::Column::Id"
        )]
        Tenant,
    }
}

pub mod message {
    // 消息表
    use crate::shared::models::base::entity_base_with_tenant;

    entity_base_with_tenant!("chat_messages", {
        conversation_id: i64,
        role: String,
        content: Json,
        token_count: Option<i32>,
        /// 所属批次（1 起；NULL = 旧数据 / 未关联批次）
        batch: Option<i32>,
        /// 所属轮次（batch 内相对轮次）
        turn: Option<i32>,
    });

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "super::conversation::Entity",
            from = "Column::ConversationId",
            to = "super::conversation::Column::Id"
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

/// 上下文压缩摘要表——压缩产物落库留档（ADR-052）
///
/// 每 `(conversation_id, batch, turn)` 一条，标记压缩点坐标；多次压缩分别留档，
/// 重建时取最后一条摘要并从压缩点之后的完整轮次拉取真实消息。
pub mod compaction_summary {
    use crate::shared::models::base::entity_base_with_tenant;

    entity_base_with_tenant!("chat_compaction_summaries", {
        conversation_id: i64,
        /// 压缩点批次（触发压缩那一轮的 batch）
        batch: i32,
        /// 压缩点轮次（触发压缩那一轮的 turn）
        turn: i32,
        /// 摘要文本（LLM 压缩产物）
        summary: String,
    });

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "super::conversation::Entity",
            from = "Column::ConversationId",
            to = "super::conversation::Column::Id"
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
