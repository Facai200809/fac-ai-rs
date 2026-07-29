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

/// 生成带 Base 字段（id + created_at + updated_at + deleted_at）的完整 entity
macro_rules! entity_base {
    ($table:literal, { $($(#[$m:meta])* $name:ident: $ty:ty),* $(,)? }) => {
        use sea_orm::entity::prelude::*;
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
    };
}
pub(crate) use entity_base;

/// 生成带 Base + tenant_id 字段的完整 entity
macro_rules! entity_base_with_tenant {
    ($table:literal, { $($(#[$m:meta])* $name:ident: $ty:ty),* $(,)? }) => {
        use sea_orm::entity::prelude::*;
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
    };
}
pub(crate) use entity_base_with_tenant;
