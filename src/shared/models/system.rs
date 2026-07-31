pub mod access_log {
    // 访问日志表
    use crate::shared::models::base::entity_base_with_tenant;

    entity_base_with_tenant!("sys_access_logs", {
        user_id: i64,
        method: String,
        path: String,
        status_code: i32,
        ip: String,
        duration_ms: Option<i64>,
    });

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "super::user::Entity",
            from = "Column::UserId",
            to = "super::user::Column::Id"
        )]
        User,
        #[sea_orm(
            belongs_to = "super::tenant::Entity",
            from = "Column::TenantId",
            to = "super::tenant::Column::Id"
        )]
        Tenant,
    }

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod agent_log {
    // 智能体日志表
    use crate::shared::models::base::entity_base_with_tenant;

    entity_base_with_tenant!("sys_agent_logs", {
        conversation_id: i64,
        level: String,
        module: String,
        message: String,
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
            belongs_to = "super::tenant::Entity",
            from = "Column::TenantId",
            to = "super::tenant::Column::Id"
        )]
        Tenant,
    }

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod tenant {
    // 租户表（根实体，无 tenant_id）
    use crate::shared::models::base::entity_base;

    entity_base!("sys_tenants", {
        name: String,
        status: String,
    });

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod group {
    // 用户组表（用于群体记忆，如家庭/班级/开发小组）
    use crate::shared::models::base::entity_base_with_tenant;

    entity_base_with_tenant!("sys_groups", {
        name: String,
        description: Option<String>,
    });

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "super::tenant::Entity",
            from = "Column::TenantId",
            to = "super::tenant::Column::Id"
        )]
        Tenant,
    }

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod user {
    // 用户表
    use crate::shared::models::base::entity_base_with_tenant;

    entity_base_with_tenant!("sys_users", {
        #[sea_orm(unique)]
        username: String,
        password_hash: String,
        display_name: Option<String>,
        group_id: Option<i64>,
        status: String,
    });

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "super::group::Entity",
            from = "Column::GroupId",
            to = "super::group::Column::Id"
        )]
        Group,
        #[sea_orm(
            belongs_to = "super::tenant::Entity",
            from = "Column::TenantId",
            to = "super::tenant::Column::Id"
        )]
        Tenant,
    }

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod role {
    // 角色表
    use crate::shared::models::base::entity_base_with_tenant;

    entity_base_with_tenant!("sys_roles", {
        name: String,
        description: Option<String>,
    });

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "super::tenant::Entity",
            from = "Column::TenantId",
            to = "super::tenant::Column::Id"
        )]
        Tenant,
    }

    impl ActiveModelBehavior for ActiveModel {}
}
