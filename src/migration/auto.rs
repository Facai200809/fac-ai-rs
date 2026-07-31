//! 自动建表（Schema API 路线）。
//!
//! 利用 sea-orm `Schema::create_table_from_entity` 从 Entity 定义自动生成 DDL，
//! 统一加上 `IF NOT EXISTS` 后执行。表已存在则跳过，适合开发 / 初始部署场景。
//!
//! Model 改了字段后，只需删库重建即可生效（不支持增量 ALTER）。
//!
//! 建表完成后自动调用 [`relations::create_relation_indexes`] 为所有关联字段创建索引。

use sea_orm::{
    sea_query::TableCreateStatement, ConnectionTrait, DatabaseConnection, Schema,
};

use super::relations;
use crate::shared::models::chat::{conversation, message};
use crate::shared::models::memory::{cold, hot, warm};
use crate::shared::models::system::{access_log, agent_log, group, role, tenant, user};

/// 自动建表：遍历全部 Entity，生成并执行 `CREATE TABLE IF NOT EXISTS`，
/// 随后为所有关联字段创建索引。
///
/// 执行顺序固定为 system → chat → memory（根实体在前）。
/// 当前无外键约束，建表顺序不影响结果；若将来新增外键，需在此调整顺序。
///
/// # 参数
///
/// - `db`：已建立的数据库连接
///
/// # 错误
///
/// 任意一条建表或索引创建语句失败即返回错误，已建成的表不回滚。
pub async fn migrate_up(db: &DatabaseConnection) -> anyhow::Result<()> {
    let backend = db.get_database_backend();
    let schema = Schema::new(backend);

    // 全部 Entity 的建表语句，顺序：system → chat → memory
    // create_table_from_entity 在 sea-orm 2.0 中只需 Entity 参数（backend 已在 Schema::new 绑定）
    let mut stmts: Vec<TableCreateStatement> = vec![
        // ── system 模块 ──
        schema.create_table_from_entity(tenant::Entity),
        schema.create_table_from_entity(user::Entity),
        schema.create_table_from_entity(role::Entity),
        schema.create_table_from_entity(group::Entity),
        schema.create_table_from_entity(access_log::Entity),
        schema.create_table_from_entity(agent_log::Entity),
        // ── chat 模块 ──
        schema.create_table_from_entity(conversation::Entity),
        schema.create_table_from_entity(message::Entity),
        // ── memory 模块 ──
        schema.create_table_from_entity(cold::Entity),
        schema.create_table_from_entity(warm::Entity),
        schema.create_table_from_entity(hot::Entity),
    ];

    // 统一追加 IF NOT EXISTS，确保可重复执行
    for stmt in &mut stmts {
        stmt.if_not_exists();
    }

    let table_count = stmts.len();
    for stmt in &stmts {
        db.execute(stmt).await?;
    }
    tracing::info!("建表完成，共 {table_count} 张表");

    // 为关联字段创建索引（不建外键约束）
    relations::create_relation_indexes(db).await?;

    Ok(())
}
