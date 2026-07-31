//! Migration 子命令：手动执行数据库自动建表。
//!
//! 使用方式：
//! ```bash
//! cargo run --features gateway -- migration
//! ```
//!
//! 执行流程：加载 config.toml → 校验配置 → 连接数据库 → 调用 `migration::auto::migrate_up`。
//! 不在任何服务启动时自动触发，必须手动调用。

use crate::migration::auto;
use crate::shared::config::loader::AppConfig;
use crate::shared::db::connector;

/// Migration 子命令入口
pub fn run() -> anyhow::Result<()> {
    let path = format!(
        "{}/src/shared/config/config.toml",
        env!("CARGO_MANIFEST_DIR")
    );

    let cfg = AppConfig::from_file(&path)?;
    cfg.validate();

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
