//! 草稿 / 忽略用例。
//!
//! 这里存放需要活体基础设施（PostgreSQL / Redis）的连接验证测试。
//! 所有用例标记 `#[ignore]`，不会随 `cargo test` 自动运行。
//!
//! 手动运行示例：
//! ```bash
//! cargo test --features gateway --lib -- tmp --ignored --nocapture
//! ```

// 以下子模块依赖 sea-orm / deadpool-redis，仅在 gateway feature 下编译
#[cfg(feature = "gateway")]
pub mod db_conn;

#[cfg(feature = "gateway")]
pub mod migrate;

#[cfg(feature = "gateway")]
pub mod redis_conn;
