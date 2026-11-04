//! LLM usage 计费记录查询（ADR-061）。
//!
//! 登录用户查询**本人名下**的 usage 明细（分页）与汇总（聚合），
//! 作用域 `tenant_id + user_id` 由 JWT auth 填充（对齐 ADR-059），不开放跨用户查询。

// selfcheck:ignore-coverage
// handler 依赖活体 DB 与请求构造（Endpoint 集成层），纯逻辑有限；聚合 SQL 与作用域过滤
// 由集成测试覆盖。缺 HTTP handler 层单测，避免无效 mock（对齐 conversation/llm handler 惯例）。

use sea_orm::{
    ColumnTrait, Condition, ConnectionTrait, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder,
    QuerySelect, Statement,
};

use crate::gateway::error::ApiError;
use crate::gateway::handler::endpoint::{Endpoint, NoBody, NoQuery, Req};
use crate::gateway::handler::Namespace;
use crate::gateway::AppState;
use crate::shared::models::usage::llm_usage::{self, Entity as Usage};
use crate::shared::schema::common::PaginatedResult;
use crate::shared::schema::usage::{UsageListQuery, UsageRecord, UsageSummary};

/// usage 查询路由组（/usage 前缀，登录用户仅本人）。
pub fn group() -> Namespace<AppState> {
    Namespace::new("usage", "LLM usage 计费记录接口（本人）", "/usage")
        .endpoint(Endpoint::new(
            "/records",
            "GET",
            "分页查询本人 usage 明细（按时间倒序）",
            |s, r| Box::pin(list_records(s, r)),
        ))
        .endpoint(Endpoint::new(
            "/summary",
            "GET",
            "查询本人 usage 汇总（次数 / token / 成本聚合）",
            |s, r| Box::pin(get_summary(s, r)),
        ))
}

/// 本人名下（tenant + user）作用域过滤条件（ADR-059 对齐）。
fn own_scope(user_id: i64, tenant_id: i64) -> Condition {
    Condition::all()
        .add(llm_usage::Column::TenantId.eq(tenant_id))
        .add(llm_usage::Column::UserId.eq(user_id))
        .add(llm_usage::Column::DeletedAt.is_null())
}

/// GET /usage/records：分页查询本人 usage 明细。
async fn list_records(
    state: AppState,
    req: Req<NoBody, UsageListQuery>,
) -> Result<PaginatedResult<Vec<UsageRecord>>, ApiError> {
    let auth = req.auth()?;
    let q = req.query();
    let page = q.page.unwrap_or(1);
    let per_page = q.per_page.unwrap_or(20);

    let select = Usage::find()
        .filter(own_scope(auth.user_id, auth.tenant_id))
        .order_by_desc(llm_usage::Column::CreatedAt);
    let total = select.clone().count(&state.db).await?;
    let items = select
        .offset(page.saturating_sub(1).saturating_mul(per_page))
        .limit(per_page)
        .all(&state.db)
        .await?;

    Ok(PaginatedResult {
        items: items.into_iter().map(UsageRecord::from).collect(),
        total,
        page,
        per_page,
        total_pages: total.div_ceil(per_page),
    })
}

/// GET /usage/summary：查询本人 usage 汇总（次数 / token / 成本聚合）。
///
/// 聚合用一条原生 SQL（sea-orm Entity API 无直接 sum 聚合组合），
/// 参数绑定走 Statement 占位符，不拼接字符串。
async fn get_summary(
    state: AppState,
    req: Req<NoBody, NoQuery>,
) -> Result<UsageSummary, ApiError> {
    let auth = req.auth()?;

    let row = state
        .db
        .query_one_raw(Statement::from_sql_and_values(
            state.db.get_database_backend(),
            "SELECT \
                COUNT(*) AS calls, \
                COALESCE(SUM(input_tokens), 0) AS input_tokens, \
                COALESCE(SUM(output_tokens), 0) AS output_tokens, \
                COALESCE(SUM(cost_usd), 0.0) AS cost_usd, \
                COALESCE(SUM(cost_cny), 0.0) AS cost_cny \
             FROM llm_usage_records \
             WHERE tenant_id = $1 AND user_id = $2 AND deleted_at IS NULL",
            [auth.tenant_id.into(), auth.user_id.into()],
        ))
        .await?
        .ok_or_else(|| ApiError::NotFound("usage 汇总不存在".into()))?;

    Ok(UsageSummary {
        calls: row.try_get::<i64>("", "calls")?,
        input_tokens: row.try_get::<i64>("", "input_tokens")?,
        output_tokens: row.try_get::<i64>("", "output_tokens")?,
        cost_usd: row.try_get::<f64>("", "cost_usd")?,
        cost_cny: row.try_get::<f64>("", "cost_cny")?,
    })
}
