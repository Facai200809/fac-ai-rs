pub mod config;
pub mod schema;
pub mod trace;

// models（sea-orm entity）和 db 依赖 sea-orm，仅在 gateway / worker feature 下编译
#[cfg(any(feature = "gateway", feature = "worker"))]
pub mod db;

#[cfg(any(feature = "gateway", feature = "worker"))]
pub mod models;

// redis 依赖 deadpool-redis / redis crate，仅在 gateway feature 下编译
#[cfg(feature = "gateway")]
pub mod redis;
