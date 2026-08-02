// 雪花 ID + 时间戳工具 + entity 基础宏

use std::sync::{Mutex, OnceLock};

use snowflake::SnowflakeIdGenerator;

static ID_GEN: OnceLock<Mutex<SnowflakeIdGenerator>> = OnceLock::new();

/// 初始化雪花 ID 生成器（machine_id / node_id: 0~31）
pub fn init_snowflake(machine_id: i32, node_id: i32) {
    let _ = ID_GEN.set(Mutex::new(SnowflakeIdGenerator::new(machine_id, node_id)));
}

/// 生成雪花 ID
pub fn next_id() -> i64 {
    ID_GEN
        .get()
        .and_then(|m| m.lock().ok())
        .map(|mut g| g.generate())
        .unwrap_or(0)
}

/// 当前毫秒时间戳
pub fn now_millis() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

// ── Entity 基础宏 ──

/// 生成带 Base 字段（id + created_at + updated_at + deleted_at）的完整 entity。
///
/// 宏同时生成 `ActiveModelBehavior` 实现，在 ORM 层自动管理 ID 和时间戳：
/// - insert 时自动填充 `id`（雪花 ID）、`created_at` 和 `deleted_at = None`
/// - 每次 save 自动刷新 `updated_at`
///
/// 业务代码无需手动设置这四个字段，构造 ActiveModel 时用 `..Default::default()` 省略。
macro_rules! entity_base {
    ($table:literal, { $($(#[$m:meta])* $name:ident: $ty:ty),* $(,)? }) => {
        use sea_orm::entity::prelude::*;
        use sea_orm::Set;
        use serde::Serialize;

        #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Serialize)]
        #[sea_orm(table_name = $table)]
        pub struct Model {
            #[sea_orm(primary_key)]
            pub id: i64,
            pub created_at: i64,
            pub updated_at: i64,
            pub deleted_at: Option<i64>,
            $(
                $(#[$m])*
                pub $name: $ty,
            )*
        }

        #[async_trait::async_trait]
        impl ActiveModelBehavior for ActiveModel {
            async fn before_save<C>(mut self, _db: &C, insert: bool) -> Result<Self, DbErr>
            where
                C: ConnectionTrait,
            {
                let now = crate::shared::models::base::now_millis();
                self.updated_at = Set(now);
                if insert {
                    self.id = Set(crate::shared::models::base::next_id());
                    self.created_at = Set(now);
                    self.deleted_at = Set(None);
                }
                Ok(self)
            }
        }

        impl crate::shared::db::SoftDeletableEntity for Entity {
            fn deleted_at_column() -> Column {
                Column::DeletedAt
            }
        }

        impl crate::shared::db::SoftDeleteActiveModel for ActiveModel {
            fn set_deleted_at(&mut self, ts: i64) {
                self.deleted_at = Set(Some(ts));
            }
        }
    };
}
pub(crate) use entity_base;

/// 生成带 Base + tenant_id 字段的完整 entity。
///
/// ID 和时间戳自动管理机制同 [`entity_base!`]。
macro_rules! entity_base_with_tenant {
    ($table:literal, { $($(#[$m:meta])* $name:ident: $ty:ty),* $(,)? }) => {
        use sea_orm::entity::prelude::*;
        use sea_orm::Set;
        use serde::Serialize;

        #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Serialize)]
        #[sea_orm(table_name = $table)]
        pub struct Model {
            #[sea_orm(primary_key)]
            pub id: i64,
            pub tenant_id: i64,
            pub created_at: i64,
            pub updated_at: i64,
            pub deleted_at: Option<i64>,
            $(
                $(#[$m])*
                pub $name: $ty,
            )*
        }

        #[async_trait::async_trait]
        impl ActiveModelBehavior for ActiveModel {
            async fn before_save<C>(mut self, _db: &C, insert: bool) -> Result<Self, DbErr>
            where
                C: ConnectionTrait,
            {
                let now = crate::shared::models::base::now_millis();
                self.updated_at = Set(now);
                if insert {
                    self.id = Set(crate::shared::models::base::next_id());
                    self.created_at = Set(now);
                    self.deleted_at = Set(None);
                }
                Ok(self)
            }
        }

        impl crate::shared::db::SoftDeletableEntity for Entity {
            fn deleted_at_column() -> Column {
                Column::DeletedAt
            }
        }

        impl crate::shared::db::SoftDeleteActiveModel for ActiveModel {
            fn set_deleted_at(&mut self, ts: i64) {
                self.deleted_at = Set(Some(ts));
            }
        }
    };
}
pub(crate) use entity_base_with_tenant;
