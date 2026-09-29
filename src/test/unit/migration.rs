//! `migration` 模块单元测试。
//!
//! 聚焦纯逻辑，不依赖活体数据库：
//! - `index_name()` 索引命名规则（单列、多列）
//! - `RELATION_INDEXES` 数据完整性（无重名、表名合法、多租户表覆盖）
//! - 增量迁移登记完整性（artifacts jsonb / 外部身份）

use std::collections::HashSet;

use crate::migration::m20260801_000001_initial::{index_name, RELATION_INDEXES};

#[test]
fn 索引名_单列() {
    assert_eq!(index_name("sys_users", &["group_id"]), "idx_sys_users_group_id");
    assert_eq!(index_name("sys_groups", &["tenant_id"]), "idx_sys_groups_tenant_id");
}

#[test]
fn 索引名_多列复合() {
    assert_eq!(
        index_name("mem_cold", &["entity_id", "entity_type"]),
        "idx_mem_cold_entity_id_entity_type"
    );
}

#[test]
fn 索引名_空列回退为表名() {
    assert_eq!(index_name("sys_users", &[]), "idx_sys_users");
}

#[test]
fn 关联索引_无重名() {
    let mut seen = HashSet::new();
    for (table, cols) in RELATION_INDEXES {
        let name = index_name(table, cols);
        assert!(seen.insert(name.clone()), "索引名重复：{name}");
    }
}

#[test]
fn 关联索引_表名全部合法() {
    let known_tables: HashSet<&str> = [
        "sys_tenants", "sys_users", "sys_groups",
        "sys_access_logs", "sys_agent_logs",
        "chat_conversations", "chat_messages",
        "mem_cold", "mem_warm", "mem_hot",
    ]
    .into_iter()
    .collect();

    for (table, _) in RELATION_INDEXES {
        assert!(
            known_tables.contains(*table),
            "未知表名：{table}"
        );
    }
}

#[test]
fn 关联索引_多租户表均含tenant_id索引() {
    // 所有使用 entity_base_with_tenant! 的表都应有 tenant_id 列，
    // 唯一例外是 tenant 表本身（根实体，用 entity_base! 无 tenant_id）。
    let tenant_tables: HashSet<&str> = [
        "sys_users", "sys_groups",
        "sys_access_logs", "sys_agent_logs",
        "chat_conversations", "chat_messages",
        "mem_cold", "mem_warm", "mem_hot",
    ]
    .into_iter()
    .collect();

    let mut tables_with_tenant_idx: HashSet<&str> = HashSet::new();
    for (table, cols) in RELATION_INDEXES {
        if cols.contains(&"tenant_id") {
            tables_with_tenant_idx.insert(*table);
        }
    }

    for table in &tenant_tables {
        assert!(
            tables_with_tenant_idx.contains(table),
            "多租户表 {table} 缺少 tenant_id 索引"
        );
    }
}

#[test]
fn 关联索引_总数为17() {
    // 单列索引 14 + 复合索引 3 = 17
    assert_eq!(RELATION_INDEXES.len(), 17);
}

// ════════════════════════════════════════════════════════════════
// ADR-028：artifacts jsonb 迁移登记完整性
// ════════════════════════════════════════════════════════════════

#[test]
fn artifacts_jsonb迁移已登记() {
    use sea_orm_migration::MigratorTrait;

    let names: Vec<String> = crate::migration::Migrator::migrations()
        .into_iter()
        .map(|m| m.name().to_string())
        .collect();

    assert!(
        names.contains(&"m20260826_000002_artifacts_jsonb".to_string()),
        "artifacts jsonb 迁移应登记在 Migrator::migrations，实际：{names:?}"
    );
}

// ════════════════════════════════════════════════════════════════
// ADR-058：外部身份迁移登记完整性（plan 057-058 步骤 01）
// ════════════════════════════════════════════════════════════════

#[test]
fn 外部身份迁移已登记() {
    use sea_orm_migration::MigratorTrait;

    let names: Vec<String> = crate::migration::Migrator::migrations()
        .into_iter()
        .map(|m| m.name().to_string())
        .collect();

    assert!(
        names.contains(&"m20260928_000001_external_user_identities".to_string()),
        "外部身份迁移（sys_users.kind + ext_user_identities）应登记在 Migrator::migrations，实际：{names:?}"
    );
}
