//! 数据库访问层。
//!
//! 提供通用的查询（[`reader`]）和增删改（[`operator`]）泛型方法，
//! 不绑定具体 Entity。
//!
//! 软删 trait [`SoftDeletableEntity`] / [`SoftDeleteActiveModel`] 由本模块定义，
//! 由 `shared/models/base` 的 entity 宏自动实现（依赖倒置）。

use sea_orm::{ActiveModelTrait, EntityTrait};

pub mod connector;
pub mod operator;
pub mod reader;

// ── 软删 trait（由 entity_base 宏自动 impl） ──

/// 软删 Entity 约束（查询侧）。
///
/// 由 `entity_base!` / `entity_base_with_tenant!` 宏自动实现，
/// 查询时通过 [`deleted_at_column`](SoftDeletableEntity::deleted_at_column)
/// 获取 deleted_at 列以过滤已删除记录（`.is_null()`）。
pub trait SoftDeletableEntity: EntityTrait {
    /// 返回 deleted_at 列，用于查询过滤。
    fn deleted_at_column() -> Self::Column;
}

/// 软删 ActiveModel 约束（写侧）。
///
/// 由 `entity_base!` / `entity_base_with_tenant!` 宏自动实现，
/// 软删时通过 [`set_deleted_at`](SoftDeleteActiveModel::set_deleted_at) 设置时间戳。
pub trait SoftDeleteActiveModel: ActiveModelTrait {
    /// 将 deleted_at 设置为给定毫秒时间戳（软删标记）。
    fn set_deleted_at(&mut self, ts: i64);
}
