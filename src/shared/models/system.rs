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
}

pub mod user {
    // 用户表
    use crate::shared::models::base::entity_base_with_tenant;

    entity_base_with_tenant!("sys_users", {
        #[sea_orm(unique)]
        username: String,
        password_hash: String,
        role: String,
        /// 身份来源：`platform` | `external`（ADR-058 决策 2，DB 默认 `platform`）
        kind: String,
        email: Option<String>,
        phone: Option<String>,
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
}

pub mod ext_user_identity {
    // 外部身份映射表（ADR-058 决策 4）：外部标识 → 内部影子身份的可查索引。
    //
    // 「外部平台的用户」在 FacAI 里就是 `sys_users` 的一行影子身份，本表只承载
    // 「(租户, 应用, 外部标识) → 影子 user_id」的映射，使归属、隔离、产物、审计
    // 全部复用既有 `user_id + tenant_id` 机制（业务层零改动）。
    use crate::shared::models::base::entity_base_with_tenant;

    entity_base_with_tenant!("ext_user_identities", {
        /// 外部应用标识（由 FacAI 生成、随 key 下发，ADR-057 决策 16）
        app_id: String,
        /// 外部平台声明的用户标识（原样存储，规范化在写入前完成）
        external_user_id: String,
        /// 指向 sys_users.id 的影子行（无外键，ADR-058 现状约束 4）
        user_id: i64,
        /// 展示名（开户时快照；展示名以 sys_users 影子行为权威）
        display_name: Option<String>,
    });

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
}

pub mod tenant_key {
    // 租户 key 表（ADR-057 决策 2）：一把 key 标识 (tenant_id, app_id)。
    //
    // 与 ADR-033 的 api-key 相比，本表的 secret **只存哈希、不可回读**：
    // 租户 key 只需比对，回读能力纯属额外风险（决策 14 / 15）。
    //
    // **不设 `last_used_at`**：key 校验在每请求热路径上，一次 UPDATE 即写放大
    // （`sys_tenant_keys` 会成为高频写表）。可观测性由访问日志承担。
    use crate::shared::models::base::entity_base_with_tenant;

    entity_base_with_tenant!("sys_tenant_keys", {
        /// key 标识：明文、可索引、随 secret 一次性下发（决策 14）
        key_id: String,
        /// secret 的 SHA-256 十六进制哈希；明文**不落库、不落日志**（决策 14 / 15）
        secret_hash: String,
        /// 外部应用标识（FacAI 生成，决策 16）——
        /// 同租户下**可多把 key 复用同一 app_id**（轮换的前提，故本列不唯一）
        app_id: String,
        /// 状态：`active` | `disabled`（值域见 `spec/database-contract.md`）
        status: String,
        /// 过期时间（毫秒时间戳；NULL = 不过期）
        expires_at: Option<i64>,
        /// 备注名（管理端区分同一 app 下的多把 key；可空）
        name: Option<String>,
    });

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
}

