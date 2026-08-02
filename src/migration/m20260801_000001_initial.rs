//! 初始建表迁移。
//!
//! 创建全部 11 张表 + 18 条关联索引（无外键约束）。
//! 内容从原 auto.rs + relations.rs 平移，是项目的 schema 基线。
//!
//! 表结构不含 `email` / `phone` 字段——这两个字段在
//! [`m20260801_000002_add_user_email_phone`] 中通过增量迁移加入。

use sea_orm_migration::prelude::*;
use sea_orm_migration::sea_query::{Alias, ColumnDef, Index, Table};

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        // ── system 模块 ──
        manager.create_table(create_tenants()).await?;
        manager.create_table(create_users()).await?;
        manager.create_table(create_roles()).await?;
        manager.create_table(create_groups()).await?;
        manager.create_table(create_access_logs()).await?;
        manager.create_table(create_agent_logs()).await?;
        // ── chat 模块 ──
        manager.create_table(create_conversations()).await?;
        manager.create_table(create_messages()).await?;
        // ── memory 模块 ──
        manager.create_table(create_mem_cold()).await?;
        manager.create_table(create_mem_warm()).await?;
        manager.create_table(create_mem_hot()).await?;

        // ── 关联索引（不建外键约束）──
        for (table, columns) in RELATION_INDEXES {
            manager.create_index(create_index(table, columns)).await?;
        }

        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        // 反序删除，避免潜在依赖问题
        for table in [
            "mem_hot",
            "mem_warm",
            "mem_cold",
            "chat_messages",
            "chat_conversations",
            "sys_agent_logs",
            "sys_access_logs",
            "sys_groups",
            "sys_roles",
            "sys_users",
            "sys_tenants",
        ] {
            manager
                .drop_table(Table::drop().table(Alias::new(table)).to_owned())
                .await?;
        }
        Ok(())
    }
}

// ── 基础字段构造 ──

/// 主键 id（BIGINT，雪花 ID，不自增）。
fn col_id() -> ColumnDef {
    ColumnDef::new(Alias::new("id"))
        .big_integer()
        .not_null()
        .primary_key()
        .to_owned()
}

/// tenant_id（BIGINT NOT NULL）。
fn col_tenant() -> ColumnDef {
    ColumnDef::new(Alias::new("tenant_id"))
        .big_integer()
        .not_null()
        .to_owned()
}

/// created_at（BIGINT NOT NULL，毫秒时间戳）。
fn col_created() -> ColumnDef {
    ColumnDef::new(Alias::new("created_at"))
        .big_integer()
        .not_null()
        .to_owned()
}

/// updated_at（BIGINT NOT NULL，毫秒时间戳）。
fn col_updated() -> ColumnDef {
    ColumnDef::new(Alias::new("updated_at"))
        .big_integer()
        .not_null()
        .to_owned()
}

/// deleted_at（BIGINT NULL，软删标记）。
fn col_deleted() -> ColumnDef {
    ColumnDef::new(Alias::new("deleted_at"))
        .big_integer()
        .null()
        .to_owned()
}

// ── 建表语句 ──

/// sys_tenants（根实体，无 tenant_id）。
fn create_tenants() -> TableCreateStatement {
    Table::create()
        .table(Alias::new("sys_tenants"))
        .col(col_id())
        .col(col_created())
        .col(col_updated())
        .col(col_deleted())
        .col(ColumnDef::new(Alias::new("name")).string().not_null())
        .col(ColumnDef::new(Alias::new("status")).string().not_null())
        .to_owned()
}

/// sys_users（多租户）。
fn create_users() -> TableCreateStatement {
    Table::create()
        .table(Alias::new("sys_users"))
        .col(col_id())
        .col(col_tenant())
        .col(col_created())
        .col(col_updated())
        .col(col_deleted())
        .col(
            ColumnDef::new(Alias::new("username"))
                .string()
                .not_null()
                .unique_key(),
        )
        .col(
            ColumnDef::new(Alias::new("password_hash"))
                .string()
                .not_null(),
        )
        .col(ColumnDef::new(Alias::new("display_name")).string().null())
        .col(ColumnDef::new(Alias::new("group_id")).big_integer().null())
        .col(ColumnDef::new(Alias::new("status")).string().not_null())
        .to_owned()
}

/// sys_roles（多租户）。
fn create_roles() -> TableCreateStatement {
    Table::create()
        .table(Alias::new("sys_roles"))
        .col(col_id())
        .col(col_tenant())
        .col(col_created())
        .col(col_updated())
        .col(col_deleted())
        .col(ColumnDef::new(Alias::new("name")).string().not_null())
        .col(ColumnDef::new(Alias::new("description")).string().null())
        .to_owned()
}

/// sys_groups（多租户）。
fn create_groups() -> TableCreateStatement {
    Table::create()
        .table(Alias::new("sys_groups"))
        .col(col_id())
        .col(col_tenant())
        .col(col_created())
        .col(col_updated())
        .col(col_deleted())
        .col(ColumnDef::new(Alias::new("name")).string().not_null())
        .col(ColumnDef::new(Alias::new("description")).string().null())
        .to_owned()
}

/// sys_access_logs（多租户）。
fn create_access_logs() -> TableCreateStatement {
    Table::create()
        .table(Alias::new("sys_access_logs"))
        .col(col_id())
        .col(col_tenant())
        .col(col_created())
        .col(col_updated())
        .col(col_deleted())
        .col(ColumnDef::new(Alias::new("user_id")).big_integer().not_null())
        .col(ColumnDef::new(Alias::new("method")).string().not_null())
        .col(ColumnDef::new(Alias::new("path")).string().not_null())
        .col(ColumnDef::new(Alias::new("status_code")).integer().not_null())
        .col(ColumnDef::new(Alias::new("ip")).string().not_null())
        .col(
            ColumnDef::new(Alias::new("duration_ms"))
                .big_integer()
                .null(),
        )
        .to_owned()
}

/// sys_agent_logs（多租户）。
fn create_agent_logs() -> TableCreateStatement {
    Table::create()
        .table(Alias::new("sys_agent_logs"))
        .col(col_id())
        .col(col_tenant())
        .col(col_created())
        .col(col_updated())
        .col(col_deleted())
        .col(
            ColumnDef::new(Alias::new("conversation_id"))
                .big_integer()
                .not_null(),
        )
        .col(ColumnDef::new(Alias::new("level")).string().not_null())
        .col(ColumnDef::new(Alias::new("module")).string().not_null())
        .col(ColumnDef::new(Alias::new("message")).string().not_null())
        .to_owned()
}

/// chat_conversations（多租户）。
fn create_conversations() -> TableCreateStatement {
    Table::create()
        .table(Alias::new("chat_conversations"))
        .col(col_id())
        .col(col_tenant())
        .col(col_created())
        .col(col_updated())
        .col(col_deleted())
        .col(ColumnDef::new(Alias::new("user_id")).big_integer().not_null())
        .col(ColumnDef::new(Alias::new("title")).string().not_null())
        .col(ColumnDef::new(Alias::new("model")).string().not_null())
        .col(
            ColumnDef::new(Alias::new("system_prompt"))
                .string()
                .null(),
        )
        .to_owned()
}

/// chat_messages（多租户）。
fn create_messages() -> TableCreateStatement {
    Table::create()
        .table(Alias::new("chat_messages"))
        .col(col_id())
        .col(col_tenant())
        .col(col_created())
        .col(col_updated())
        .col(col_deleted())
        .col(
            ColumnDef::new(Alias::new("conversation_id"))
                .big_integer()
                .not_null(),
        )
        .col(ColumnDef::new(Alias::new("role")).string().not_null())
        .col(ColumnDef::new(Alias::new("content")).string().not_null())
        .col(ColumnDef::new(Alias::new("token_count")).integer().null())
        .to_owned()
}

/// mem_cold（多租户）。
fn create_mem_cold() -> TableCreateStatement {
    create_mem_table("mem_cold")
}

/// mem_warm（多租户）。
fn create_mem_warm() -> TableCreateStatement {
    create_mem_table("mem_warm")
}

/// mem_hot（多租户）。
fn create_mem_hot() -> TableCreateStatement {
    create_mem_table("mem_hot")
}

/// 三张记忆表字段完全一致，抽公共函数。
fn create_mem_table(table_name: &str) -> TableCreateStatement {
    Table::create()
        .table(Alias::new(table_name))
        .col(col_id())
        .col(col_tenant())
        .col(col_created())
        .col(col_updated())
        .col(col_deleted())
        .col(ColumnDef::new(Alias::new("entity_id")).big_integer().not_null())
        .col(ColumnDef::new(Alias::new("entity_type")).string().not_null())
        .col(ColumnDef::new(Alias::new("key")).string().not_null())
        .col(ColumnDef::new(Alias::new("value")).string().not_null())
        .to_owned()
}

// ── 索引 ──

/// 关联字段索引声明（与原 relations.rs 一致）。
///
/// 格式：(表名, 索引列)。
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
    ("mem_cold", &["entity_id", "entity_type"]),
    ("mem_cold", &["tenant_id"]),
    ("mem_warm", &["entity_id", "entity_type"]),
    ("mem_warm", &["tenant_id"]),
    ("mem_hot", &["entity_id", "entity_type"]),
    ("mem_hot", &["tenant_id"]),
];

/// 构造索引语句：`idx_{table}_{col1}_{col2}`。
fn create_index(table: &str, columns: &[&str]) -> IndexCreateStatement {
    let name = index_name(table, columns);
    let mut idx = Index::create();
    idx.name(&name).table(Alias::new(table));
    for col in columns {
        idx.col(Alias::new(*col));
    }
    idx.to_owned()
}

/// 生成索引名：`idx_{table}_{col1}_{col2}`。
/// 空列列表回退为 `idx_{table}`。
pub(crate) fn index_name(table: &str, columns: &[&str]) -> String {
    let mut name = format!("idx_{table}");
    for col in columns {
        name.push('_');
        name.push_str(col);
    }
    name
}
