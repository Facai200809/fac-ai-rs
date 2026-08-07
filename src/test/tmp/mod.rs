//! 草稿 / 忽略用例。
//!
//! 这里存放需要活体基础设施（PostgreSQL / Redis）的连接验证测试。
//! 所有用例标记 `#[ignore]`，不会随 `cargo test` 自动运行。
//!
//! 手动运行示例：
//! ```bash
//! cargo test --lib -- tmp --ignored --nocapture
//! ```

pub mod agui_wire;
pub mod checkpoint;
pub mod db_conn;
pub mod migrate;
pub mod redis_conn;
pub mod resume_decisions;
