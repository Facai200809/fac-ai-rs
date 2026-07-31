//! 关联字段索引管理。
//!
//! 设计原则：**不建外键约束，但为所有关联字段建索引**。
//!
//! 外键约束带来删除/更新级联的维护负担和写入性能损耗，
//! 而关联字段的查询性能通过普通索引即可保障。
//!
//! 索引声明集中在本文件，与 Model 的 `Relation` 枚举一一对应。
//! 每条声明指定「表名 + 单列或多列字段」，由 [`create_relation_indexes`] 统一执行。

use sea_orm::sea_query::{Index, IndexCreateStatement};
use sea_orm::{ConnectionTrait, DatabaseConnection};

/// 关联字段索引声明。
///
/// 字段顺序：(表名, 索引列)。
/// 多列复合索引列在前、单列在后；同一张表的多个关联列各自独立索引。
pub(crate) const RELATION_INDEXES: &[(&str, &[&str])] = &[
    // ── system 模块 ──
    ("sys_users", &["group_id"]),
    ("sys_users", &["tenant_id"]),
    ("sys_roles", &["tenant_id"]),
    ("sys_groups", &["tenant_id"]),
    ("sys_access_logs", &["user_id"]),
    ("sys_access_logs", &["tenant_id"]),
    ("sys_agent_logs", &["conversation_id"]),
    ("sys_agent_logs", &["tenant_id"]),
    // ── chat 模块 ──
    ("chat_conversations", &["user_id"]),
    ("chat_conversations", &["tenant_id"]),
    ("chat_messages", &["conversation_id"]),
    ("chat_messages", &["tenant_id"]),
    // ── memory 模块 ──
    // entity_id + entity_type 是多态关联，按复合索引处理
    ("mem_cold", &["entity_id", "entity_type"]),
    ("mem_cold", &["tenant_id"]),
    ("mem_warm", &["entity_id", "entity_type"]),
    ("mem_warm", &["tenant_id"]),
    ("mem_hot", &["entity_id", "entity_type"]),
    ("mem_hot", &["tenant_id"]),
];

/// 为所有关联字段创建索引（`CREATE INDEX IF NOT EXISTS`）。
///
/// 在 [`auto::migrate_up`](super::auto::migrate_up) 建表完成后调用。
/// 索引命名规则：`idx_{table}_{col1}_{col2}`，多列用下划线拼接。
///
/// # 错误
///
/// 任意一条索引创建失败即返回错误。
pub async fn create_relation_indexes(db: &DatabaseConnection) -> anyhow::Result<()> {
    let mut stmts: Vec<IndexCreateStatement> = Vec::with_capacity(RELATION_INDEXES.len());
    for (table, columns) in RELATION_INDEXES {
        let index_name = index_name(table, columns);
        let mut stmt = Index::create();
        stmt.name(&index_name).table(*table);
        for col in *columns {
            stmt.col(*col);
        }
        stmt.if_not_exists();
        stmts.push(stmt);
    }

    let total = stmts.len();
    for stmt in &stmts {
        db.execute(stmt).await?;
    }

    tracing::info!("关联索引创建完成，共 {total} 条");
    Ok(())
}

/// 生成索引名：`idx_{table}_{col1}_{col2}`
pub(crate) fn index_name(table: &str, columns: &[&str]) -> String {
    let mut name = format!("idx_{table}");
    for col in columns {
        name.push('_');
        name.push_str(col);
    }
    name
}
