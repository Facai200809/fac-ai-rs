//! 数据库（PostgreSQL）连接验证测试。
//!
//! 依赖活体 PostgreSQL，默认 `#[ignore]`。
//!
//! 运行方式：
//! ```bash
//! cargo test --features gateway --lib -- db_conn --ignored --nocapture
//! ```

use sea_orm::ConnectionTrait;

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

#[tokio::test]
#[ignore = "需要活体 PostgreSQL，手动运行"]
async fn 数据库连接与查询成功() {
    let cfg = load_config();
    let db = connector::connect(&cfg.database)
        .await
        .expect("数据库连接失败");

    // 执行简单查询验证连接可用性
    db.execute_unprepared("SELECT 1")
        .await
        .expect("SELECT 1 执行失败");
}
