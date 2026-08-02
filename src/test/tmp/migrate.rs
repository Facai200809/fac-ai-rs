//! 数据库迁移（sea-orm-migration）验证测试。
//!
//! 依赖活体 PostgreSQL，默认 `#[ignore]`。
//! 验证 `Migrator::up` 能在远程数据库上成功执行全部迁移。
//!
//! 运行方式：
//! ```bash
//! cargo test --lib -- migrate --ignored --nocapture
//! ```

use sea_orm::FromQueryResult;
use sea_orm_migration::MigratorTrait;

use crate::migration::Migrator;
use crate::shared::config::loader::AppConfig;
use crate::shared::db::connector;

/// 从 `src/shared/config/config.toml` 加载完整配置。
fn load_config() -> AppConfig {
    let path = format!(
        "{}/src/shared/config/config.toml",
        env!("CARGO_MANIFEST_DIR")
    );
    AppConfig::from_file(&path).expect("加载 config.toml 失败")
}

/// 用于查询 information_schema.tables 的轻量结构。
#[derive(FromQueryResult)]
struct TableInfo {
    table_name: String,
}

/// 用于查询 pg_indexes 的轻量结构。
#[derive(FromQueryResult)]
struct IndexInfo {
    indexname: String,
    tablename: String,
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL，手动运行"]
async fn 迁移_创建全部11张表() {
    let cfg = load_config();
    let db = connector::connect(&cfg.database)
        .await
        .expect("数据库连接失败");

    // 执行迁移
    Migrator::up(&db, None)
        .await
        .expect("迁移失败");

    // 查询 public schema 下所有以 mas 项目约定前缀开头的表
    let tables: Vec<TableInfo> = TableInfo::find_by_statement(sea_orm::Statement::from_sql_and_values(
        db.get_database_backend(),
        r#"SELECT table_name FROM information_schema.tables
           WHERE table_schema = 'public'
             AND table_name IN (
               'sys_tenants','sys_users','sys_roles','sys_groups',
               'sys_access_logs','sys_agent_logs',
               'chat_conversations','chat_messages',
               'mem_cold','mem_warm','mem_hot'
             )
           ORDER BY table_name"#,
        [],
    ))
    .all(&db)
    .await
    .expect("查询表列表失败");

    let table_names: Vec<&str> = tables.iter().map(|t| t.table_name.as_str()).collect();
    println!("已创建的表：{table_names:?}");

    assert_eq!(
        tables.len(),
        11,
        "期望 11 张表，实际 {} 张：{table_names:?}",
        tables.len()
    );
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL，手动运行"]
async fn 迁移_可重复执行_幂等() {
    let cfg = load_config();
    let db = connector::connect(&cfg.database)
        .await
        .expect("数据库连接失败");

    // 连续执行两次，第二次不应报错（框架自动跳过已应用的迁移）
    Migrator::up(&db, None)
        .await
        .expect("第一次迁移失败");
    Migrator::up(&db, None)
        .await
        .expect("第二次迁移（幂等验证）失败");
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL，手动运行"]
async fn 关联索引_全部创建成功() {
    let cfg = load_config();
    let db = connector::connect(&cfg.database)
        .await
        .expect("数据库连接失败");

    // 先确保表和索引都存在
    Migrator::up(&db, None)
        .await
        .expect("迁移失败");

    // 查询所有 idx_ 前缀的索引
    let indexes: Vec<IndexInfo> = IndexInfo::find_by_statement(sea_orm::Statement::from_sql_and_values(
        db.get_database_backend(),
        r#"SELECT indexname, tablename FROM pg_indexes
           WHERE schemaname = 'public' AND indexname LIKE 'idx_%'
           ORDER BY tablename, indexname"#,
        [],
    ))
    .all(&db)
    .await
    .expect("查询索引列表失败");

    for idx in &indexes {
        println!("  {} on {}", idx.indexname, idx.tablename);
    }

    // 18 条关联索引（单列 15 + 复合 3）
    assert_eq!(
        indexes.len(),
        18,
        "期望 18 条关联索引，实际 {} 条",
        indexes.len()
    );
}
