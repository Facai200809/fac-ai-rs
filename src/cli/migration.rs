//! Migration 子命令：手动执行数据库自动建表。
//!
//! 使用方式：
//! ```bash
//! cargo run -- migration
//! ```
//!
//! 执行流程：连接数据库 → 调用 `migration::auto::migrate_up`。
//! 配置由入口加载后传入，不再自行读文件（coding-rule §7）。

use crate::migration::auto;
use crate::shared::config::loader::AppConfig;
use crate::shared::db::connector;

/// Migration 子命令入口
pub fn run(cfg: &AppConfig) -> anyhow::Result<()> {
    println!("正在连接数据库 {}:{}", cfg.database.host, cfg.database.port);

    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async {
        let db = connector::connect(&cfg.database).await?;
        println!("数据库连接成功，开始执行自动建表...");
        auto::migrate_up(&db).await
    })?;

    println!("数据库迁移完成。");
    Ok(())
}
