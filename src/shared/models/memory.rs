pub mod cold {
    // 冷区记忆（关联用户或组）
    use crate::shared::models::base::entity_base_with_tenant;

    entity_base_with_tenant!("mem_cold", {
        entity_id: i64,
        entity_type: String, // "group" | "user"
        key: String,
        value: String,
    });

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod warm {
    // 温区记忆（关联用户或组）
    use crate::shared::models::base::entity_base_with_tenant;

    entity_base_with_tenant!("mem_warm", {
        entity_id: i64,
        entity_type: String, // "group" | "user"
        key: String,
        value: String,
    });

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod hot {
    // 热区记忆（关联用户或组）
    use crate::shared::models::base::entity_base_with_tenant;

    entity_base_with_tenant!("mem_hot", {
        entity_id: i64,
        entity_type: String, // "group" | "user"
        key: String,
        value: String,
    });

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}
