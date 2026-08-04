pub mod cold {
    // 冷区记忆（长期用户画像）
    use crate::shared::models::base::entity_base_with_tenant;

    entity_base_with_tenant!("mem_cold", {
        entity_id: i64,
        entity_type: String, // "group" | "user"
        key: String,
        value: String,
        source_conversation_id: Option<i64>,
        confidence: f64,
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

pub mod warm {
    // 温区记忆（近期会话摘要）
    use crate::shared::models::base::entity_base_with_tenant;

    entity_base_with_tenant!("mem_warm", {
        entity_id: i64,
        entity_type: String, // "group" | "user"
        key: String,
        value: String,
        source_conversation_id: Option<i64>,
        expires_at: Option<i64>,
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

pub mod hot {
    // 热区记忆（当前会话临时态，绑定 conversation_id）
    use crate::shared::models::base::entity_base_with_tenant;

    entity_base_with_tenant!("mem_hot", {
        entity_id: i64,
        entity_type: String, // "group" | "user"
        key: String,
        value: String,
        conversation_id: Option<i64>,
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
