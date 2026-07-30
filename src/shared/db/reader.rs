// 这里不绑 model，用泛型做通用查询方法的封装（ one | all | list， 支持入参 filters, orders, pagination, 只有 list 需要 pagination）
// 调用方自行构建 Select 查询（含 filter / order），这里负责执行 + 分页

use sea_orm::{DatabaseConnection, EntityTrait, PaginatorTrait, QuerySelect};

use crate::shared::schema::common::{PaginatedResult, Pagination};

/// 查询单条记录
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

/// 查询全部匹配记录（无分页，适合数据量可控的场景）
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

/// 分页查询（自动统计 total）
///
/// 用法：
/// ```ignore
/// let pager = Pagination::new(1, 20);
/// let result = list(db, Chat::find().filter(Column::UserId.eq("xxx")), &pager).await?;
/// // result.items, result.total, result.total_pages
/// ```
pub async fn list<E>(
    db: &DatabaseConnection,
    query: sea_orm::Select<E>,
    pagination: &Pagination,
) -> anyhow::Result<PaginatedResult<Vec<E::Model>>>
where
    E: EntityTrait,
    E::Model: Sync,
{
    let total = query.clone().count(db).await?;
    let items = query
        .offset(pagination.offset())
        .limit(pagination.per_page)
        .all(db)
        .await?;

    let total_pages = if total == 0 {
        0
    } else {
        (total + pagination.per_page - 1) / pagination.per_page
    };

    Ok(PaginatedResult {
        items,
        total,
        page: pagination.page,
        per_page: pagination.per_page,
        total_pages,
    })
}
