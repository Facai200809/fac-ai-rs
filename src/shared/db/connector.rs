use sea_orm::{Database, DatabaseConnection};
use std::time::Duration;

use crate::shared::config::loader::DatabaseConfig;

/// 建立数据库连接池
pub async fn connect(cfg: &DatabaseConfig) -> anyhow::Result<DatabaseConnection> {
    let url = cfg.url();
    let mut opt = sea_orm::ConnectOptions::new(url);
    opt.max_connections(cfg.max_connections)
        .connect_timeout(Duration::from_secs(10))
        .idle_timeout(Duration::from_secs(300));

    let db = Database::connect(opt).await?;
    // 仅记录 host:port，不泄露含密码的完整连接串（coding-rule.md §4）。
    tracing::info!("数据库连接成功: {}:{}", cfg.host, cfg.port);
    Ok(db)
}
