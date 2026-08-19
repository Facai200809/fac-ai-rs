//! 通用查询层。
//!
//! 提供三种查询方式：
//! - `one(db, Select<E>)`：单条查询（调用方自行构建 Select）
//! - `all(db, Select<E>)`：全量查询（调用方自行构建 Select）
//! - `list(db, ListQuery)`：分页查询（配置式过滤 + 排序，由 `FilterBuilder` 驱动）
//!
//! `FilterBuilder` trait 为 `Select<E>` 扩展 `apply_filters` / `apply_orders`，
//! 通过 `Column::from_str()` 运行时解析字段名，将 `FilterItem` 映射为 sea-orm 查询条件。

use std::str::FromStr;

use sea_orm::{
    ColumnTrait, DatabaseConnection, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder,
    QuerySelect,
};

use crate::shared::schema::common::{
    FilterFunc, FilterItem, FilterValue, ListQuery, OrderBy, PaginatedResult,
};

// ── FilterValue → sea_orm::Value 转换 ──

/// 将 [`FilterValue`] 转换为 `sea_orm::Value`，供 `Expr::col(col).eq()` 等方法使用。
/// `List` 变体不支持（应通过 `is_in` 处理）。
fn filter_value_to_sea(v: &FilterValue) -> sea_orm::sea_query::Value {
    match v {
        FilterValue::String(s) => s.clone().into(),
        FilterValue::Int(i) => (*i).into(),
        FilterValue::Float(f) => (*f).into(),
        FilterValue::Bool(b) => (*b).into(),
        FilterValue::List(_) => {
            panic!("List 值应通过 is_in 处理，不应走 filter_value_to_sea")
        }
    }
}

// ── FilterBuilder ──

/// 为 `Select<E>` 扩展配置式过滤和排序能力。
///
/// 通过 `Column::from_str(field)` 运行时解析字段名，
/// 按 `FilterFunc` 映射到对应的 sea-orm 查询条件。
pub trait FilterBuilder<E: EntityTrait> {
    /// 应用过滤条件列表。
    ///
    /// 遍历每个 `FilterItem`，解析字段名后按操作符构造查询条件。
    /// 非法字段名返回 `anyhow::Error`。
    fn apply_filters(self, filters: &[FilterItem]) -> anyhow::Result<Self>
    where
        E::Column: ColumnTrait + FromStr,
        Self: QueryFilter + Sized,
    {
        let mut current = self;
        for f in filters {
            let col = E::Column::from_str(&f.field)
                .map_err(|_| anyhow::anyhow!("无效的过滤字段: '{}'", f.field))?;

            match f.func {
                FilterFunc::IN => match &f.value {
                    Some(FilterValue::List(vals)) => {
                        current = current.filter(col.is_in(vals.clone()));
                    }
                    _ => anyhow::bail!("IN 过滤要求 List 类型值, 字段: '{}'", f.field),
                },
                FilterFunc::EQ => match &f.value {
                    Some(v) => current = current.filter(col.eq(filter_value_to_sea(v))),
                    None => anyhow::bail!("EQ 过滤要求非空值, 字段: '{}'", f.field),
                },
                FilterFunc::NE => match &f.value {
                    Some(v) => current = current.filter(col.ne(filter_value_to_sea(v))),
                    None => anyhow::bail!("NE 过滤要求非空值, 字段: '{}'", f.field),
                },
                FilterFunc::GT => match &f.value {
                    Some(v) => current = current.filter(col.gt(filter_value_to_sea(v))),
                    None => anyhow::bail!("GT 过滤要求非空值, 字段: '{}'", f.field),
                },
                FilterFunc::GTE => match &f.value {
                    Some(v) => current = current.filter(col.gte(filter_value_to_sea(v))),
                    None => anyhow::bail!("GTE 过滤要求非空值, 字段: '{}'", f.field),
                },
                FilterFunc::LT => match &f.value {
                    Some(v) => current = current.filter(col.lt(filter_value_to_sea(v))),
                    None => anyhow::bail!("LT 过滤要求非空值, 字段: '{}'", f.field),
                },
                FilterFunc::LTE => match &f.value {
                    Some(v) => current = current.filter(col.lte(filter_value_to_sea(v))),
                    None => anyhow::bail!("LTE 过滤要求非空值, 字段: '{}'", f.field),
                },
                FilterFunc::LIKE => match &f.value {
                    Some(FilterValue::String(s)) => {
                        current = current.filter(col.like(format!("%{s}%")));
                    }
                    _ => anyhow::bail!("LIKE 过滤要求 String 类型值, 字段: '{}'", f.field),
                },
                FilterFunc::NULL => {
                    current = current.filter(col.is_null());
                }
                FilterFunc::NotNull => {
                    current = current.filter(col.is_not_null());
                }
            }
        }
        Ok(current)
    }

    /// 应用排序列表。
    fn apply_orders(self, orders: &[OrderBy]) -> anyhow::Result<Self>
    where
        E::Column: ColumnTrait + FromStr,
        Self: QueryOrder + Sized,
    {
        let mut current = self;
        for o in orders {
            let col = E::Column::from_str(&o.field)
                .map_err(|_| anyhow::anyhow!("无效的排序字段: '{}'", o.field))?;
            if o.desc {
                current = current.order_by_desc(col);
            } else {
                current = current.order_by_asc(col);
            }
        }
        Ok(current)
    }
}

impl<E: EntityTrait> FilterBuilder<E> for sea_orm::Select<E> {}

// ── 查询函数 ──

/// 查询单条记录（调用方自行构建 Select）
///
/// 用法：`one(db, User::find().filter(Column::Username.eq("alice"))).await?`
pub async fn one<E>(
    db: &DatabaseConnection,
    query: sea_orm::Select<E>,
) -> anyhow::Result<Option<E::Model>>
where
    E: EntityTrait,
    E::Model: Sync,
{
    Ok(query.one(db).await?)
}

/// 查询全部匹配记录（无分页，调用方自行构建 Select）
///
/// 用法：`all(db, Chat::find().filter(Column::UserId.eq("xxx"))).await?`
pub async fn all<E>(
    db: &DatabaseConnection,
    query: sea_orm::Select<E>,
) -> anyhow::Result<Vec<E::Model>>
where
    E: EntityTrait,
    E::Model: Sync,
{
    Ok(query.all(db).await?)
}

/// 配置式分页查询（ListQuery 驱动：filters + order_by + pagination）
///
/// 内部用 `FilterBuilder` 将 `FilterItem` 映射为 sea-orm 查询条件，
/// `OrderBy` 映射为排序，`Pagination` 驱动 offset/limit。
///
/// 用法：
/// ```ignore
/// let query = ListQuery {
///     pagination: Pagination::new(1, 20),
///     filters: vec![FilterItem::eq("conversation_id", 42)],
///     order_by: vec![OrderBy::desc("created_at")],
/// };
/// let result = list(db, query).await?;
/// ```
pub async fn list<E>(
    db: &DatabaseConnection,
    query: ListQuery,
) -> anyhow::Result<PaginatedResult<Vec<E::Model>>>
where
    E: EntityTrait,
    E::Model: Sync,
    E::Column: ColumnTrait + FromStr,
{
    let select: sea_orm::Select<E> = E::find();
    let select = select.apply_filters(&query.filters)?;
    // 全局默认排序：未显式指定任何排序时，按 updated_at 降序（最新更新在前）
    let select = if query.order_by.is_empty() {
        select.apply_orders(std::slice::from_ref(&OrderBy::desc("updated_at")))?
    } else {
        select.apply_orders(&query.order_by)?
    };

    let total = select.clone().count(db).await?;
    let items = select
        .offset(query.pagination.offset())
        .limit(query.pagination.per_page)
        .all(db)
        .await?;

    let total_pages = if total == 0 {
        0
    } else {
        total.div_ceil(query.pagination.per_page)
    };

    Ok(PaginatedResult {
        items,
        total,
        page: query.pagination.page,
        per_page: query.pagination.per_page,
        total_pages,
    })
}
