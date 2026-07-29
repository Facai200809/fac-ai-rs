use sea_orm::{Database, DatabaseConnection};
use std::time::Duration;

use crate::shared::config::loader::DatabaseConfig;

/// 建立数据库连接池
pub async fn connect(cfg: &DatabaseConfig) -> anyhow::Result<DatabaseConnection> {
    let mut opt = sea_orm::ConnectOptions::new(&cfg.url);
    opt.max_connections(cfg.max_connections)
        .connect_timeout(Duration::from_secs(10))
        .idle_timeout(Duration::from_secs(300));

    let db = Database::connect(opt).await?;
    tracing::info!("数据库连接成功: {}", cfg.url);
    Ok(db)
}
