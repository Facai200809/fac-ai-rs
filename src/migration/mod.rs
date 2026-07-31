//! 数据库迁移模块。
//!
//! 与 `agent` / `gateway` / `worker` 同级，作为应用层模块存在。
//! 依赖方向：`migration → shared::models + shared::db`，天然合法。
//!
//! ## 子模块
//!
//! - [`auto`]：基于 sea-orm `Schema` API，从 Entity 定义自动生成
//!   `CREATE TABLE IF NOT EXISTS`，适合开发环境 / 初始部署的一键建表。
//! - [`relations`]：关联字段索引管理——不建外键约束，但为所有关联字段
//!   建普通索引，保障查询性能。
//! - 未来增量迁移脚本按时间线追加（如 `m20260901_add_xxx.rs`）。
//!
//! ## 设计取舍
//!
//! 当前阶段（从零建库）用 `auto` + `relations` 即可，Model 改了表结构自动跟着变。
//! 将来需要增量 `ALTER TABLE` 时再引入 `sea-orm-migration` 框架，
//! 不影响 `auto` / `relations` 的使用。

pub mod auto;
pub mod relations;
