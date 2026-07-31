pub mod conversation {
    // 对话表
    use crate::shared::models::base::entity_base_with_tenant;

    entity_base_with_tenant!("chat_conversations", {
        user_id: i64,
        title: String,
        model: String,
        system_prompt: Option<String>,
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

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod message {
    // 消息表
    use crate::shared::models::base::entity_base_with_tenant;

    entity_base_with_tenant!("chat_messages", {
        conversation_id: i64,
        role: String,
        content: String,
        token_count: Option<i32>,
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

    impl ActiveModelBehavior for ActiveModel {}
}
