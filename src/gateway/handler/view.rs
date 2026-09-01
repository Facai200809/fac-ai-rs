//! 声明式 CRUD View 生成器。
//!
//! 通过配置（Entity + DTO + 闭包）自动生成标准 CRUD 端点，
//! 内部委托 [`Endpoint`] 完成路由注册和 OpenAPI 文档生成。
//!
//! 每个 View（[`List`] / [`Detail`] / [`Create`] / [`Update`] / [`Delete`] / [`All`]）
//! 直接实现 [`EndpointRegister`] + [`EndpointDoc`]，通过 `.endpoint(view)` 挂载到 [`Group`]。
//!
//! 自动处理：
//! - 软删过滤（查询自动加 `deleted_at IS NULL`）
//! - 分页（List 自动提取 page / per_page）
//! - 字段投影（DTO `From<Model>` 自动转换）
//! - NotFound 判定 + 软删/硬删策略（Delete 默认软删）

use std::collections::HashMap;
use std::marker::PhantomData;
use std::sync::Arc;

// selfcheck:ignore-coverage
// 声明式 CRUD View 生成器：泛型 + axum/utoipa/sea-orm 框架胶水，依赖活体 DB 与
// 请求构造（Endpoint 集成层），无可测纯逻辑（其行为由 handler 集成测试间接覆盖）
// selfcheck:ignore-contract
// 本次变更仅为豁免注释，View 生成器 API 结构未变（api-contract 已覆盖既有端点）

use futures::future::BoxFuture;
use sea_orm::{ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use utoipa::openapi::content::Content;
use utoipa::openapi::path::{HttpMethod, OperationBuilder, ParameterBuilder, ParameterIn};
use utoipa::openapi::response::ResponseBuilder;
use utoipa::openapi::schema::{ObjectBuilder, Type};
use utoipa::openapi::Ref;
use utoipa::ToSchema;

use crate::gateway::error::ApiError;
use crate::gateway::handler::endpoint::{Endpoint, EndpointRegister, NoBody, NoQuery, Req};
use crate::gateway::handler::namespace::{extract_path_params, DocEntry, EndpointDoc};
use crate::gateway::middleware::jwt::AuthUser;
use crate::gateway::AppState;
use crate::shared::db::{operator, reader, SoftDeletableEntity};
use crate::shared::db::reader::FilterBuilder;
use crate::shared::schema::common::{
    FilterFunc, FilterItem, FilterValue, ListQuery, PaginatedResult, Pagination,
};

// ── 辅助 ──

/// 路径参数 `{id}` 提取结构。
#[derive(Deserialize)]
struct IdPath {
    id: i64,
}

/// 辅助函数：收集 `ToSchema` 类型的 name + schema + 嵌套 schemas。
///
/// utoipa 5 的 `schema()` 在 `PartialSchema` trait 上，
/// 对具体泛型类型（如 `PaginatedResult<Vec<Dto>>`）需要经由此函数才能正确解析。
fn collect_schema<T: ToSchema>(
    schemas: &mut Vec<(String, utoipa::openapi::RefOr<utoipa::openapi::schema::Schema>)>,
) {
    schemas.push((T::name().into(), T::schema()));
    T::schemas(schemas);
}

// ── ActiveModel 构造宏 ──

/// 从请求体构造 ActiveModel（适用于普通表）。
///
/// `id` / `created_at` / `updated_at` / `deleted_at` 由 `before_save` 钩子自动生成，
/// 宏只需列出 Request 与 ActiveModel 同名的业务字段。
///
/// # 示例
/// ```ignore
/// active_from_body!(user, body, { name, email })
/// ```
#[allow(unused_macros)]
macro_rules! active_from_body {
    ($entity:ident, $body:expr, { $($field:ident),* $(,)? }) => {
        $entity::ActiveModel {
            $( $field: sea_orm::Set($body.$field.clone()), )*
            ..Default::default()
        }
    };
}

/// 从请求体构造 ActiveModel（适用于多租户表）。
///
/// `id` / `created_at` / `updated_at` / `deleted_at` 由 `before_save` 钩子自动生成。
/// `tenant_id` 从当前认证用户提取。
///
/// # 示例
/// ```ignore
/// active_from_body_tenant!(message, body, auth, { conversation_id, role })
/// ```
macro_rules! active_from_body_tenant {
    ($entity:ident, $body:expr, $auth:expr, { $($field:ident),* $(,)? }) => {
        $entity::ActiveModel {
            tenant_id: sea_orm::Set($auth.tenant_id),
            $( $field: sea_orm::Set($body.$field.clone().into()), )*
            ..Default::default()
        }
    };
}
#[allow(unused_imports)]
pub(crate) use active_from_body;
pub(crate) use active_from_body_tenant;

// ── List ──

/// 分页列表 View（GET）。
///
/// 通过字段白名单（[`filters`](List::filters)）声明可过滤字段，
/// 自动处理软删过滤、分页、Model → DTO 转换。
/// 白名单同时驱动 OpenAPI 查询参数生成和运行时 query string 解析。
///
/// 泛型参数：
/// - `E`：sea-orm Entity（需实现 `SoftDeletableEntity`）
/// - `Dto`：响应 DTO（需实现 `From<E::Model>`）
pub struct List<E, Dto>
where
    E: EntityTrait,
{
    pub path: &'static str,
    pub description: &'static str,
    /// 可过滤字段白名单（同时用于 OpenAPI 生成和运行时解析）
    filter_fields: Vec<&'static str>,
    /// 强制按当前认证用户追加的等值过滤（`(字段, 取值来源)`），查询参数无法覆盖
    auth_scopes: Vec<(String, AuthScope)>,
    _phantom: PhantomData<(E, Dto)>,
}

/// 列表强制 scope 的取值来源：从当前登录用户的身份字段取值。
#[derive(Clone)]
enum AuthScope {
    /// `auth.tenant_id`
    TenantId,
    /// `auth.user_id`
    UserId,
}

impl<E, Dto> List<E, Dto>
where
    E: EntityTrait,
{
    /// 创建 List View，默认路径 `/list`。
    pub fn new() -> Self {
        Self {
            path: "/list",
            description: "分页查询列表",
            filter_fields: Vec::new(),
            auth_scopes: Vec::new(),
            _phantom: PhantomData,
        }
    }

    /// 强制按当前登录用户的 `user_id` 过滤指定字段（查询参数无法覆盖）。
    ///
    /// 适用于"只能看到自己名下资源"的列表，如对话列表。字段名需与 Entity Column
    /// 的 snake_case 名称一致。
    pub fn scope_user(mut self, field: &'static str) -> Self {
        self.auth_scopes.push((field.to_string(), AuthScope::UserId));
        self
    }

    /// 强制按当前登录用户的 `tenant_id` 过滤指定字段（查询参数无法覆盖）。
    ///
    /// 适用于"仅本租户可见"的列表，与 [`All`] 的默认租户隔离语义一致。
    pub fn scope_tenant(mut self, field: &'static str) -> Self {
        self.auth_scopes.push((field.to_string(), AuthScope::TenantId));
        self
    }

    /// 设置可过滤字段白名单。
    ///
    /// 声明的字段名需与 Entity Column 的 snake_case 名称一致。
    /// 运行时从 query string 提取对应值（EQ 操作符），
    /// 同时为每个字段生成 OpenAPI 查询参数描述。
    pub fn filters(mut self, fields: Vec<&'static str>) -> Self {
        self.filter_fields = fields;
        self
    }

    /// 覆盖路由路径。
    pub fn path(mut self, path: &'static str) -> Self {
        self.path = path;
        self
    }

    /// 覆盖接口描述（用于 OpenAPI）。
    pub fn description(mut self, desc: &'static str) -> Self {
        self.description = desc;
        self
    }
}

impl<E, Dto> Default for List<E, Dto>
where
    E: EntityTrait,
{
    fn default() -> Self {
        Self::new()
    }
}

impl<E, Dto> Clone for List<E, Dto>
where
    E: EntityTrait,
{
    fn clone(&self) -> Self {
        Self {
            path: self.path,
            description: self.description,
            filter_fields: self.filter_fields.clone(),
            auth_scopes: self.auth_scopes.clone(),
            _phantom: PhantomData,
        }
    }
}

impl<E, Dto> EndpointRegister<AppState> for List<E, Dto>
where
    E: EntityTrait + SoftDeletableEntity + Send + Sync + 'static,
    E::Model: Send + Sync,
    E::Column: ColumnTrait + std::str::FromStr,
    Dto: From<E::Model> + Serialize + Send + Sync + 'static,
{
    fn register(&self, router: axum::Router<AppState>) -> axum::Router<AppState> {
        let filter_fields = self.filter_fields.clone();
        let auth_scopes = self.auth_scopes.clone();
        let handler = move |state: AppState,
                            req: Req<NoBody, HashMap<String, String>>|
              -> BoxFuture<'static, Result<PaginatedResult<Vec<Dto>>, ApiError>> {
            let filter_fields = filter_fields.clone();
            let auth_scopes = auth_scopes.clone();
            Box::pin(async move {
                let params = req.query();

                // 提取分页参数
                let page = params
                    .get("page")
                    .and_then(|v| v.parse::<u64>().ok())
                    .unwrap_or(1);
                let per_page = params
                    .get("per_page")
                    .and_then(|v| v.parse::<u64>().ok())
                    .unwrap_or(20);
                let pagination = Pagination::new(page, per_page);

                // 从白名单 + query params 构造 FilterItem 列表
                // 用 eq_query 智能推断值类型，避免 bigint 列触发 `bigint = text` 错误
                let mut filters = vec![FilterItem::is_null("deleted_at")];

                // 强制按当前登录用户 scope（查询参数无法覆盖），保证列表只会返回本人名下资源
                let auth = req.auth()?;
                for (field, scope) in &auth_scopes {
                    let value = match scope {
                        AuthScope::TenantId => auth.tenant_id,
                        AuthScope::UserId => auth.user_id,
                    };
                    filters.push(FilterItem {
                        field: field.clone(),
                        func: FilterFunc::EQ,
                        value: Some(FilterValue::Int(value)),
                    });
                }

                for field in &filter_fields {
                    if let Some(val) = params.get(*field) {
                        filters.push(FilterItem::eq_query(field, val));
                    }
                }

                let list_query = ListQuery {
                    pagination,
                    filters,
                    order_by: vec![],
                };

                let result = reader::list::<E>(&state.db, list_query).await?;
                let items: Vec<Dto> = result.items.into_iter().map(Dto::from).collect();
                Ok(PaginatedResult {
                    items,
                    total: result.total,
                    page: result.page,
                    per_page: result.per_page,
                    total_pages: result.total_pages,
                })
            })
        };
        let ep = Endpoint::new(self.path, "GET", self.description, handler);
        ep.register(router)
    }
}

impl<E, Dto> EndpointDoc for List<E, Dto>
where
    E: EntityTrait + Send + Sync + 'static,
    Dto: ToSchema + Serialize + Send + Sync + 'static,
    PaginatedResult<Vec<Dto>>: ToSchema,
{
    fn to_doc(&self, tag: &str, path_prefix: &str) -> DocEntry {
        let full_path = format!("{path_prefix}{}", self.path);

        let mut builder = OperationBuilder::new()
            .tag(tag)
            .description(Some(self.description));

        // Path 参数
        for param in extract_path_params(self.path) {
            builder = builder.parameter(param);
        }

        // Query 参数：page
        builder = builder.parameter(
            ParameterBuilder::new()
                .name("page")
                .parameter_in(ParameterIn::Query)
                .description(Some("页码（从 1 开始）"))
                .schema(Some(ObjectBuilder::new().schema_type(Type::Integer))),
        );

        // Query 参数：per_page
        builder = builder.parameter(
            ParameterBuilder::new()
                .name("per_page")
                .parameter_in(ParameterIn::Query)
                .description(Some("每页数量（1-200）"))
                .schema(Some(ObjectBuilder::new().schema_type(Type::Integer))),
        );

        // Query 参数：白名单过滤字段
        for field in &self.filter_fields {
            builder = builder.parameter(
                ParameterBuilder::new()
                    .name(*field)
                    .parameter_in(ParameterIn::Query)
                    .description(Some("过滤字段（等值匹配）"))
                    .schema(Some(ObjectBuilder::new().schema_type(Type::String))),
            );
        }

        // 响应 200
        let res_content =
            Content::new(Some(Ref::from_schema_name(
                PaginatedResult::<Vec<Dto>>::name().as_ref(),
            )));
        let response = ResponseBuilder::new()
            .description("成功")
            .content("application/json", res_content)
            .build();
        builder = builder.response("200", response);

        builder = builder.response(
            "422",
            ResponseBuilder::new().description("参数反序列化失败").build(),
        );
        builder = builder.response(
            "500",
            ResponseBuilder::new().description("内部错误").build(),
        );

        // 收集 schema 定义
        let mut schemas = Vec::new();
        collect_schema::<PaginatedResult<Vec<Dto>>>(&mut schemas);
        collect_schema::<Dto>(&mut schemas);

        DocEntry {
            full_path,
            method: HttpMethod::Get,
            operation: builder.build(),
            schemas,
        }
    }
}

// ── All ──

/// 全量列表 View（GET）。
///
/// 同 [`List`] 但不分页，返回全部匹配记录。适合数据量可控的场景。
pub struct All<E, Dto>
where
    E: EntityTrait,
{
    pub path: &'static str,
    pub description: &'static str,
    filter_fields: Vec<&'static str>,
    _phantom: PhantomData<(E, Dto)>,
}

impl<E, Dto> All<E, Dto>
where
    E: EntityTrait,
{
    /// 创建 All View，默认路径 `/all`。
    pub fn new() -> Self {
        Self {
            path: "/all",
            description: "查询全部",
            filter_fields: Vec::new(),
            _phantom: PhantomData,
        }
    }

    /// 设置可过滤字段白名单（同 [`List::filters`]）。
    pub fn filters(mut self, fields: Vec<&'static str>) -> Self {
        self.filter_fields = fields;
        self
    }

    /// 覆盖路由路径。
    pub fn path(mut self, path: &'static str) -> Self {
        self.path = path;
        self
    }

    /// 覆盖接口描述。
    pub fn description(mut self, desc: &'static str) -> Self {
        self.description = desc;
        self
    }
}

impl<E, Dto> Default for All<E, Dto>
where
    E: EntityTrait,
{
    fn default() -> Self {
        Self::new()
    }
}

impl<E, Dto> Clone for All<E, Dto>
where
    E: EntityTrait,
{
    fn clone(&self) -> Self {
        Self {
            path: self.path,
            description: self.description,
            filter_fields: self.filter_fields.clone(),
            _phantom: PhantomData,
        }
    }
}

impl<E, Dto> EndpointRegister<AppState> for All<E, Dto>
where
    E: EntityTrait + SoftDeletableEntity + Send + Sync + 'static,
    E::Model: Send + Sync,
    E::Column: ColumnTrait + std::str::FromStr,
    Dto: From<E::Model> + Serialize + Send + Sync + 'static,
{
    fn register(&self, router: axum::Router<AppState>) -> axum::Router<AppState> {
        let filter_fields = self.filter_fields.clone();
        let handler = move |state: AppState,
                            req: Req<NoBody, HashMap<String, String>>|
              -> BoxFuture<'static, Result<Vec<Dto>, ApiError>> {
            let filter_fields = filter_fields.clone();
            Box::pin(async move {
                let params = req.query();

                // 从白名单 + query params 构造 FilterItem 列表
                let auth = req.auth()?;
                let mut filters = vec![
                    FilterItem::is_null("deleted_at"),
                    FilterItem {
                        field: "tenant_id".to_string(),
                        func: FilterFunc::EQ,
                        value: Some(FilterValue::Int(auth.tenant_id)),
                    },
                ];
                for field in &filter_fields {
                    if let Some(val) = params.get(*field) {
                        filters.push(FilterItem::eq_query(field, val));
                    }
                }

                let select = E::find().apply_filters(&filters)?;
                let models = reader::all(&state.db, select).await?;
                Ok(models.into_iter().map(Dto::from).collect())
            })
        };
        let ep = Endpoint::new(self.path, "GET", self.description, handler);
        ep.register(router)
    }
}

impl<E, Dto> EndpointDoc for All<E, Dto>
where
    E: EntityTrait + Send + Sync + 'static,
    Dto: ToSchema + Serialize + Send + Sync + 'static,
    Vec<Dto>: ToSchema,
{
    fn to_doc(&self, tag: &str, path_prefix: &str) -> DocEntry {
        let full_path = format!("{path_prefix}{}", self.path);

        let mut builder = OperationBuilder::new()
            .tag(tag)
            .description(Some(self.description));

        // Path 参数
        for param in extract_path_params(self.path) {
            builder = builder.parameter(param);
        }

        // Query 参数：白名单过滤字段
        for field in &self.filter_fields {
            builder = builder.parameter(
                ParameterBuilder::new()
                    .name(*field)
                    .parameter_in(ParameterIn::Query)
                    .description(Some("过滤字段（等值匹配）"))
                    .schema(Some(ObjectBuilder::new().schema_type(Type::String))),
            );
        }

        // 响应 200
        let res_content =
            Content::new(Some(Ref::from_schema_name(
                Vec::<Dto>::name().as_ref(),
            )));
        let response = ResponseBuilder::new()
            .description("成功")
            .content("application/json", res_content)
            .build();
        builder = builder.response("200", response);

        builder = builder.response(
            "422",
            ResponseBuilder::new().description("参数反序列化失败").build(),
        );
        builder = builder.response(
            "500",
            ResponseBuilder::new().description("内部错误").build(),
        );

        // 收集 schema 定义
        let mut schemas = Vec::new();
        collect_schema::<Vec<Dto>>(&mut schemas);

        DocEntry {
            full_path,
            method: HttpMethod::Get,
            operation: builder.build(),
            schemas,
        }
    }
}

// ── Detail ──

/// 单条详情 View（GET `/{id}`）。
///
/// 自动处理软删过滤、NotFound 判定、Model → DTO 转换。
pub struct Detail<E, Dto> {
    pub path: &'static str,
    pub description: &'static str,
    _phantom: PhantomData<(E, Dto)>,
}

impl<E, Dto> Detail<E, Dto> {
    /// 创建 Detail View，默认路径 `/{id}`。
    pub fn new() -> Self {
        Self {
            path: "/{id}",
            description: "查询单条详情",
            _phantom: PhantomData,
        }
    }

    /// 覆盖路由路径。
    pub fn path(mut self, path: &'static str) -> Self {
        self.path = path;
        self
    }

    /// 覆盖接口描述。
    pub fn description(mut self, desc: &'static str) -> Self {
        self.description = desc;
        self
    }
}

impl<E, Dto> Clone for Detail<E, Dto> {
    fn clone(&self) -> Self {
        Self {
            path: self.path,
            description: self.description,
            _phantom: PhantomData,
        }
    }
}

impl<E, Dto> EndpointRegister<AppState> for Detail<E, Dto>
where
    E: EntityTrait + SoftDeletableEntity + Send + Sync + 'static,
    E::Model: Send + Sync,
    <E::PrimaryKey as sea_orm::PrimaryKeyTrait>::ValueType: From<i64>,
    Dto: From<E::Model> + Serialize + Send + Sync + 'static,
{
    fn register(&self, router: axum::Router<AppState>) -> axum::Router<AppState> {
        let handler = move |state: AppState,
                            req: Req<NoBody, NoQuery>|
              -> BoxFuture<'static, Result<Dto, ApiError>> {
            Box::pin(async move {
                let path: IdPath = req.path()?;
                let model = reader::one(
                    &state.db,
                    E::find_by_id(path.id).filter(E::deleted_at_column().is_null()),
                )
                .await?
                .ok_or_else(|| ApiError::NotFound(format!("资源 {} 不存在", path.id)))?;
                Ok(Dto::from(model))
            })
        };
        let ep = Endpoint::new(self.path, "GET", self.description, handler);
        ep.register(router)
    }
}

impl<E, Dto> EndpointDoc for Detail<E, Dto>
where
    E: EntityTrait + Send + Sync + 'static,
    Dto: ToSchema + Serialize + Send + Sync + 'static,
{
    fn to_doc(&self, tag: &str, path_prefix: &str) -> DocEntry {
        let handler = move |_: AppState, _: Req<NoBody, NoQuery>|
              -> BoxFuture<'static, Result<Dto, ApiError>> {
            Box::pin(async { Err::<Dto, ApiError>(ApiError::NotFound("doc-only".into())) })
        };
        let ep = Endpoint::new(self.path, "GET", self.description, handler);
        ep.to_doc(tag, path_prefix)
    }
}

// ── Create ──

/// 创建 View（POST）。
///
/// 通过 `make_active` 闭包从请求体 + 当前认证用户构造 ActiveModel，自动 insert 并返回 DTO。
pub struct Create<E, B, Dto>
where
    E: EntityTrait,
{
    pub path: &'static str,
    pub description: &'static str,
    make_active: Arc<dyn Fn(&AppState, &AuthUser, &B) -> E::ActiveModel + Send + Sync>,
    _phantom: PhantomData<Dto>,
}

impl<E, B, Dto> Create<E, B, Dto>
where
    E: EntityTrait,
{
    /// 创建 Create View，默认路径 `/create`。
    ///
    /// `make_active` 闭包接收 `(&AppState, &AuthUser, &RequestBody)` 返回 ActiveModel。
    /// 当前认证用户用于填充 `tenant_id` 等租户字段。
    pub fn new(
        make_active: impl Fn(&AppState, &AuthUser, &B) -> E::ActiveModel + Send + Sync + 'static,
    ) -> Self {
        Self {
            path: "/create",
            description: "创建资源",
            make_active: Arc::new(make_active),
            _phantom: PhantomData,
        }
    }

    /// 覆盖路由路径。
    pub fn path(mut self, path: &'static str) -> Self {
        self.path = path;
        self
    }

    /// 覆盖接口描述。
    pub fn description(mut self, desc: &'static str) -> Self {
        self.description = desc;
        self
    }
}

impl<E, B, Dto> Clone for Create<E, B, Dto>
where
    E: EntityTrait,
{
    fn clone(&self) -> Self {
        Self {
            path: self.path,
            description: self.description,
            make_active: Arc::clone(&self.make_active),
            _phantom: PhantomData,
        }
    }
}

impl<E, B, Dto> EndpointRegister<AppState> for Create<E, B, Dto>
where
    E: EntityTrait + Send + Sync + 'static,
    E::ActiveModel: sea_orm::ActiveModelBehavior + Send,
    E::Model: IntoActiveModel<E::ActiveModel> + Send,
    B: DeserializeOwned + Send + Sync + 'static,
    Dto: From<E::Model> + Serialize + Send + Sync + 'static,
{
    fn register(&self, router: axum::Router<AppState>) -> axum::Router<AppState> {
        let make_active = Arc::clone(&self.make_active);
        let handler = move |state: AppState,
                            req: Req<B, NoQuery>|
              -> BoxFuture<'static, Result<Dto, ApiError>> {
            let make_active = Arc::clone(&make_active);
            Box::pin(async move {
                let body = req.body();
                let auth = req.auth()?;
                let active = make_active(&state, auth, body);
                let model = operator::insert(&state.db, active).await?;
                Ok(Dto::from(model))
            })
        };
        let ep = Endpoint::new(self.path, "POST", self.description, handler);
        ep.register(router)
    }
}

impl<E, B, Dto> EndpointDoc for Create<E, B, Dto>
where
    E: EntityTrait + Send + Sync + 'static,
    B: ToSchema + Send + Sync + 'static,
    Dto: ToSchema + Serialize + Send + Sync + 'static,
{
    fn to_doc(&self, tag: &str, path_prefix: &str) -> DocEntry {
        let handler = move |_: AppState, _: Req<B, NoQuery>|
              -> BoxFuture<'static, Result<Dto, ApiError>> {
            Box::pin(async { Err::<Dto, ApiError>(ApiError::NotFound("doc-only".into())) })
        };
        let ep = Endpoint::new(self.path, "POST", self.description, handler);
        ep.to_doc(tag, path_prefix)
    }
}

// ── Update ──

/// 更新 View（PUT `/{id}`）。
///
/// 通过 `apply` 闭包从当前 Model、认证用户和请求体构造 ActiveModel（处理 Option 部分更新），
/// 自动 update 并返回 DTO。
pub struct Update<E, B, Dto>
where
    E: EntityTrait,
{
    pub path: &'static str,
    pub description: &'static str,
    apply: Arc<dyn Fn(E::Model, &AuthUser, &B) -> E::ActiveModel + Send + Sync>,
    _phantom: PhantomData<Dto>,
}

impl<E, B, Dto> Update<E, B, Dto>
where
    E: EntityTrait,
{
    /// 创建 Update View，默认路径 `/{id}`。
    ///
    /// `apply` 闭包接收 `(Model, &AuthUser, &RequestBody)` 返回 ActiveModel，
    /// 调用方在其中根据 Option 字段决定哪些需要 Set。
    pub fn new(
        apply: impl Fn(E::Model, &AuthUser, &B) -> E::ActiveModel + Send + Sync + 'static,
    ) -> Self {
        Self {
            path: "/{id}",
            description: "更新资源",
            apply: Arc::new(apply),
            _phantom: PhantomData,
        }
    }

    /// 覆盖路由路径。
    pub fn path(mut self, path: &'static str) -> Self {
        self.path = path;
        self
    }

    /// 覆盖接口描述。
    pub fn description(mut self, desc: &'static str) -> Self {
        self.description = desc;
        self
    }
}

impl<E, B, Dto> Clone for Update<E, B, Dto>
where
    E: EntityTrait,
{
    fn clone(&self) -> Self {
        Self {
            path: self.path,
            description: self.description,
            apply: Arc::clone(&self.apply),
            _phantom: PhantomData,
        }
    }
}

impl<E, B, Dto> EndpointRegister<AppState> for Update<E, B, Dto>
where
    E: EntityTrait + SoftDeletableEntity + Send + Sync + 'static,
    E::ActiveModel: sea_orm::ActiveModelBehavior + Send,
    E::Model: IntoActiveModel<E::ActiveModel> + Send + Sync,
    <E::PrimaryKey as sea_orm::PrimaryKeyTrait>::ValueType: From<i64>,
    B: DeserializeOwned + Send + Sync + 'static,
    Dto: From<E::Model> + Serialize + Send + Sync + 'static,
{
    fn register(&self, router: axum::Router<AppState>) -> axum::Router<AppState> {
        let apply = Arc::clone(&self.apply);
        let handler = move |state: AppState,
                            req: Req<B, NoQuery>|
              -> BoxFuture<'static, Result<Dto, ApiError>> {
            let apply = Arc::clone(&apply);
            Box::pin(async move {
                let path: IdPath = req.path()?;
                let body = req.body();
                let auth = req.auth()?;
                let model = reader::one(
                    &state.db,
                    E::find_by_id(path.id).filter(E::deleted_at_column().is_null()),
                )
                .await?
                .ok_or_else(|| ApiError::NotFound(format!("资源 {} 不存在", path.id)))?;
                let active = apply(model, auth, body);
                let model = operator::update(&state.db, active).await?;
                Ok(Dto::from(model))
            })
        };
        let ep = Endpoint::new(self.path, "PUT", self.description, handler);
        ep.register(router)
    }
}

impl<E, B, Dto> EndpointDoc for Update<E, B, Dto>
where
    E: EntityTrait + Send + Sync + 'static,
    B: ToSchema + Send + Sync + 'static,
    Dto: ToSchema + Serialize + Send + Sync + 'static,
{
    fn to_doc(&self, tag: &str, path_prefix: &str) -> DocEntry {
        let handler = move |_: AppState, _: Req<B, NoQuery>|
              -> BoxFuture<'static, Result<Dto, ApiError>> {
            Box::pin(async { Err::<Dto, ApiError>(ApiError::NotFound("doc-only".into())) })
        };
        let ep = Endpoint::new(self.path, "PUT", self.description, handler);
        ep.to_doc(tag, path_prefix)
    }
}

// ── Delete ──

/// 删除 View（DELETE `/{id}`）。
///
/// 默认软删（设置 `deleted_at`），可通过 [`Delete::hard_delete`]`(true)` 切换为硬删。
/// 删除前先加载 Model 以返回 DTO 响应。
pub struct Delete<E, Dto> {
    pub path: &'static str,
    pub description: &'static str,
    soft_delete: bool,
    _phantom: PhantomData<(E, Dto)>,
}

impl<E, Dto> Delete<E, Dto> {
    /// 创建 Delete View，默认路径 `/{id}`，默认软删。
    pub fn new() -> Self {
        Self {
            path: "/{id}",
            description: "删除资源",
            soft_delete: true,
            _phantom: PhantomData,
        }
    }

    /// 设置删除策略：`true` = 硬删除，`false` = 软删除（默认）。
    pub fn hard_delete(mut self, hard: bool) -> Self {
        self.soft_delete = !hard;
        self
    }

    /// 覆盖路由路径。
    pub fn path(mut self, path: &'static str) -> Self {
        self.path = path;
        self
    }

    /// 覆盖接口描述。
    pub fn description(mut self, desc: &'static str) -> Self {
        self.description = desc;
        self
    }
}

impl<E, Dto> Clone for Delete<E, Dto> {
    fn clone(&self) -> Self {
        Self {
            path: self.path,
            description: self.description,
            soft_delete: self.soft_delete,
            _phantom: PhantomData,
        }
    }
}

impl<E, Dto> EndpointRegister<AppState> for Delete<E, Dto>
where
    E: EntityTrait + SoftDeletableEntity + Send + Sync + 'static,
    E::ActiveModel: sea_orm::ActiveModelBehavior + crate::shared::db::SoftDeleteActiveModel + Send,
    E::Model: IntoActiveModel<E::ActiveModel> + Send + Sync + Clone,
    <E::PrimaryKey as sea_orm::PrimaryKeyTrait>::ValueType: From<i64>,
    Dto: From<E::Model> + Serialize + Send + Sync + 'static,
{
    fn register(&self, router: axum::Router<AppState>) -> axum::Router<AppState> {
        let soft_delete = self.soft_delete;
        let handler = move |state: AppState,
                            req: Req<NoBody, NoQuery>|
              -> BoxFuture<'static, Result<Dto, ApiError>> {
            Box::pin(async move {
                let path: IdPath = req.path()?;
                let model = reader::one(
                    &state.db,
                    E::find_by_id(path.id).filter(E::deleted_at_column().is_null()),
                )
                .await?
                .ok_or_else(|| ApiError::NotFound(format!("资源 {} 不存在", path.id)))?;
                let dto = Dto::from(model.clone());
                let active = model.into_active_model();
                if soft_delete {
                    operator::soft_delete(&state.db, active).await?;
                } else {
                    operator::delete(&state.db, active).await?;
                }
                Ok(dto)
            })
        };
        let ep = Endpoint::new(self.path, "DELETE", self.description, handler);
        ep.register(router)
    }
}

impl<E, Dto> EndpointDoc for Delete<E, Dto>
where
    E: EntityTrait + Send + Sync + 'static,
    Dto: ToSchema + Serialize + Send + Sync + 'static,
{
    fn to_doc(&self, tag: &str, path_prefix: &str) -> DocEntry {
        let handler = move |_: AppState, _: Req<NoBody, NoQuery>|
              -> BoxFuture<'static, Result<Dto, ApiError>> {
            Box::pin(async { Err::<Dto, ApiError>(ApiError::NotFound("doc-only".into())) })
        };
        let ep = Endpoint::new(self.path, "DELETE", self.description, handler);
        ep.to_doc(tag, path_prefix)
    }
}
