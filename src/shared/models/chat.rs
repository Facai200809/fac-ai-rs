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
    pub enum Relation {}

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
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}
