//! Migration 子命令：执行数据库版本化迁移。
//!
//! 使用方式：
//! ```bash
//! cargo run -- migration
//! ```
//!
//! 执行流程：连接数据库 → sea-orm-migration 框架自动执行所有未应用的迁移。
//! 迁移历史记录在 `_seaql_migrations` 表，重复执行不会重复应用。
//! 配置由入口加载后传入，不再自行读文件（coding-rule §6）。

// selfcheck:ignore-coverage
// CLI 迁移命令：依赖活体数据库执行迁移，无可测纯逻辑

use sea_orm_migration::MigratorTrait;

use crate::migration::Migrator;
use crate::shared::config::loader::AppConfig;
use crate::shared::db::connector;

/// Migration 子命令入口
pub fn run(cfg: &AppConfig) -> anyhow::Result<()> {
    println!("正在连接数据库 {}:{}", cfg.database.host, cfg.database.port);

    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async {
        let db = connector::connect(&cfg.database).await?;
        println!("数据库连接成功，开始执行迁移...");
        Migrator::up(&db, None)
            .await
            .map_err(|e| anyhow::anyhow!("迁移失败: {e}"))?;
        Ok::<(), anyhow::Error>(())
    })?;

    println!("数据库迁移完成。");
    Ok(())
}
