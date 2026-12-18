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
//! - 归属作用域（[`AuthScopes`]）：同一资源的作用域**单点声明**，由 `List` / `Detail` /
//!   `Update` / `Delete` 共用——列表不可见的资源，按 ID 亦不可见（返回 404），
//!   且不因角色豁免（ADR-059）

use std::collections::HashMap;
use std::marker::PhantomData;
use std::sync::Arc;

// 纯逻辑测试归属（本文件**不申请** selfcheck:ignore-coverage——它含可测纯逻辑）：
// - 作用域折算（`AuthScopes::to_filters`）→ `src/test/unit/resource_scope.rs`
// - 声明式 View 的路由元数据（`route_path` / `route_method`，ADR-057 决策 4）
//   → `src/test/unit/view_route_meta.rs`
// 其余为泛型 + axum/utoipa/sea-orm 框架胶水，行为由 handler 集成测试间接覆盖。
// selfcheck:ignore-contract
// 本文件是框架层（View 生成器），不是对外 API 契约的承载点——端点的请求/响应结构与
// 路由由各资源 DTO + spec/api-contract.md 描述。本次「详情/更新/删除与列表作用域对齐」
// 的行为变化已同步至 spec/auth-contract.md §5 与 spec/api-contract.md（ADR-059）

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
use crate::shared::schema::system::UserRole;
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

// ── 作用域声明 ──

/// 作用域字段的取值来源：从当前登录用户的身份字段取值。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuthScope {
    /// 取 `auth.tenant_id`
    TenantId,
    /// 取 `auth.user_id`
    UserId,
    /// 取 `auth.tenant_id`，但 `SuperAdmin` 豁免（不加该条件）。
    ///
    /// 管理面资源专用（ADR-066 决策 1）：`TenantAdmin` 锁定本租户，
    /// `SuperAdmin` 保持跨租户全量管理能力不变。
    TenantUnlessSuper,
}

/// 资源归属作用域声明：一组 `(字段, 取值来源)`。
///
/// **单点声明**：同一资源的作用域只在资源装配处声明一次，由 `List` / `Detail` /
/// `Update` / `Delete` 共用（ADR-059 决策 1）。禁止各 View 各自声明。
///
/// 「无归属作用域」必须显式写成 [`AuthScopes::none`]——这是该资源的**意图**，
/// 而不是漏配（ADR-059 决策 4）。`items` 保持私有，外部无法伪造已声明的作用域。
#[derive(Clone, Debug, Default)]
pub struct AuthScopes {
    items: Vec<(String, AuthScope)>,
}

impl AuthScopes {
    /// 显式声明「该资源无归属作用域」——**这是有意为之，不是遗漏**（ADR-059 决策 4）。
    pub fn none() -> Self {
        Self { items: Vec::new() }
    }

    /// 按当前租户过滤指定字段（字段名同 Entity Column 的 snake_case 名）。
    pub fn tenant(field: &'static str) -> Self {
        Self {
            items: vec![(field.to_string(), AuthScope::TenantId)],
        }
    }

    /// 按当前租户过滤指定字段，但 `SuperAdmin` 豁免（管理面资源，ADR-066 决策 1）。
    pub fn tenant_unless_super(field: &'static str) -> Self {
        Self {
            items: vec![(field.to_string(), AuthScope::TenantUnlessSuper)],
        }
    }

    /// 按当前登录用户过滤指定字段（字段名同 Entity Column 的 snake_case 名）。
    pub fn user(field: &'static str) -> Self {
        Self {
            items: vec![(field.to_string(), AuthScope::UserId)],
        }
    }

    /// 链式追加租户过滤（与 [`Self::tenant`] 等价，用于组合多个字段）。
    pub fn and_tenant(mut self, field: &'static str) -> Self {
        self.items.push((field.to_string(), AuthScope::TenantId));
        self
    }

    /// 链式追加用户过滤（与 [`Self::user`] 等价，用于组合多个字段）。
    pub fn and_user(mut self, field: &'static str) -> Self {
        self.items.push((field.to_string(), AuthScope::UserId));
        self
    }

    /// 是否未声明任何作用域。
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// 折算为查询过滤条件：`(字段, 取值来源)` → `FilterItem`（EQ，值取自身份）。
    ///
    /// **全项目唯一的「作用域 → SQL 条件」转换点**；各处一律复用，禁止自行拼 `FilterItem`
    /// （`coding-rule.md` §8）。声明顺序即条件顺序，保证同一资源改造前后 SQL 一致。
    pub(crate) fn to_filters(&self, auth: &AuthUser) -> Vec<FilterItem> {
        self.items
            .iter()
            .filter_map(|(field, scope)| {
                // 豁免角色返回 None → 不生成该条件（`TenantUnlessSuper` 对超管）
                let value = match scope {
                    AuthScope::TenantId => Some(auth.tenant_id),
                    AuthScope::UserId => Some(auth.user_id),
                    AuthScope::TenantUnlessSuper => (auth.role != UserRole::SuperAdmin)
                        .then_some(auth.tenant_id),
                };
                value.map(|value| FilterItem {
                    field: field.clone(),
                    func: FilterFunc::EQ,
                    value: Some(FilterValue::Int(value)),
                })
            })
            .collect()
    }
}

// ── 资源级组合器 ──

/// 同一资源的 CRUD View 构造器：四类 View 从同一份作用域派生。
///
/// 这是「作用域单点声明、各 View 共用」的**结构性保证**——`List` / `Detail` /
/// `Update` / `Delete` 的 `with_scopes` 为模块内私有，外部只能经本类型构造，
/// 因而无法给同一资源的 `List` 与 `Detail` 配出不同作用域（ADR-059 理由 2）。
///
/// `Create` 不在其中：其归属由 `auth` 填充，不存在「按 ID 访问他人资源」的入口
/// （ADR-059 决策 6）。
#[derive(Clone, Default)]
pub struct Resource {
    scopes: AuthScopes,
}

impl Resource {
    /// 无归属作用域的资源（显式声明意图，见 [`AuthScopes::none`]）。
    pub fn unscoped() -> Self {
        Self {
            scopes: AuthScopes::none(),
        }
    }

    /// 带归属作用域的资源。
    pub fn scoped(scopes: AuthScopes) -> Self {
        Self { scopes }
    }

    /// 只读访问本资源的作用域（供测试核对）。
    pub fn scopes(&self) -> &AuthScopes {
        &self.scopes
    }

    /// 分页列表 View（作用域由本资源注入）。
    pub fn list<E, Dto>(&self) -> List<E, Dto>
    where
        E: EntityTrait,
    {
        List::with_scopes(self.scopes.clone())
    }

    /// 全量列表 View（作用域由本资源注入）。
    pub fn all<E, Dto>(&self) -> All<E, Dto>
    where
        E: EntityTrait,
    {
        All::with_scopes(self.scopes.clone())
    }

    /// 详情 View（作用域由本资源注入）。
    pub fn detail<E, Dto>(&self) -> Detail<E, Dto> {
        Detail::with_scopes(self.scopes.clone())
    }

    /// 更新 View（`apply` 闭包语义不变，作用域由本资源注入）。
    pub fn update<E, B, Dto>(
        &self,
        apply: impl Fn(E::Model, &AuthUser, &B) -> E::ActiveModel + Send + Sync + 'static,
    ) -> Update<E, B, Dto>
    where
        E: EntityTrait,
    {
        Update::with_scopes(self.scopes.clone(), apply)
    }

    /// 删除 View（默认软删；`hard_delete` 语义不变，作用域由本资源注入）。
    pub fn delete<E, Dto>(&self) -> Delete<E, Dto> {
        Delete::with_scopes(self.scopes.clone())
    }
}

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
    /// 归属作用域（由 [`Resource`] 在资源装配处单点声明后注入）
    scopes: AuthScopes,
    _phantom: PhantomData<(E, Dto)>,
}

impl<E, Dto> List<E, Dto>
where
    E: EntityTrait,
{
    /// **无默认构造**：作用域必须显式声明（`AuthScopes::none()` 表示有意不加）。
    ///
    /// 模块内可见：外部只能经 [`Resource`] 构造，从而绕不过「同一资源共用一份作用域」
    /// 的约束（ADR-059 理由 2）。
    fn with_scopes(scopes: AuthScopes) -> Self {
        Self {
            path: "/list",
            description: "分页查询列表",
            filter_fields: Vec::new(),
            scopes,
            _phantom: PhantomData,
        }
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

impl<E, Dto> Clone for List<E, Dto>
where
    E: EntityTrait,
{
    fn clone(&self) -> Self {
        Self {
            path: self.path,
            description: self.description,
            filter_fields: self.filter_fields.clone(),
            scopes: self.scopes.clone(),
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
    // 路由元数据（ADR-057 决策 4）：`Namespace::only()` 按 (method, path) 挑端点，
    // 声明式 View 也在此过滤范围内（如 conversation 的 /list 属开放子集）。
    fn route_path(&self) -> &'static str {
        self.path
    }

    fn route_method(&self) -> &'static str {
        "GET"
    }

    fn register(&self, router: axum::Router<AppState>) -> axum::Router<AppState> {
        let filter_fields = self.filter_fields.clone();
        let scopes = self.scopes.clone();
        let handler = move |state: AppState,
                            req: Req<NoBody, HashMap<String, String>>|
              -> BoxFuture<'static, Result<PaginatedResult<Vec<Dto>>, ApiError>> {
            let filter_fields = filter_fields.clone();
            let scopes = scopes.clone();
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

                // 强制按当前登录用户 scope（查询参数无法覆盖），保证列表只会返回本人名下资源；
                // 空作用域（AuthScopes::none）时完全跳过，SQL 与改造前逐字一致
                let auth = req.auth()?;
                if !scopes.is_empty() {
                    filters.extend(scopes.to_filters(auth));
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
    fn route_path(&self) -> &'static str {
        self.path
    }

    fn route_method(&self) -> &'static str {
        "GET"
    }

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
///
/// **归属作用域必须由调用方显式声明**（`Resource::scoped(...)`）：改造前本 View 会
/// 无条件追加 `tenant_id` 过滤，现改为由 [`AuthScopes`] 决定（ADR-059）。启用前
/// 必须显式声明 `AuthScopes::tenant("tenant_id")`，否则不产生任何租户隔离。
pub struct All<E, Dto>
where
    E: EntityTrait,
{
    pub path: &'static str,
    pub description: &'static str,
    filter_fields: Vec<&'static str>,
    /// 归属作用域（由 [`Resource`] 在资源装配处单点声明后注入）
    scopes: AuthScopes,
    _phantom: PhantomData<(E, Dto)>,
}

impl<E, Dto> All<E, Dto>
where
    E: EntityTrait,
{
    /// **无默认构造**：作用域必须显式声明（`AuthScopes::none()` 表示有意不加）。
    ///
    /// 模块内可见：外部只能经 [`Resource`] 构造。
    fn with_scopes(scopes: AuthScopes) -> Self {
        Self {
            path: "/all",
            description: "查询全部",
            filter_fields: Vec::new(),
            scopes,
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

impl<E, Dto> Clone for All<E, Dto>
where
    E: EntityTrait,
{
    fn clone(&self) -> Self {
        Self {
            path: self.path,
            description: self.description,
            filter_fields: self.filter_fields.clone(),
            scopes: self.scopes.clone(),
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
    fn route_path(&self) -> &'static str {
        self.path
    }

    fn route_method(&self) -> &'static str {
        "GET"
    }

    fn register(&self, router: axum::Router<AppState>) -> axum::Router<AppState> {
        let filter_fields = self.filter_fields.clone();
        let scopes = self.scopes.clone();
        let handler = move |state: AppState,
                            req: Req<NoBody, HashMap<String, String>>|
              -> BoxFuture<'static, Result<Vec<Dto>, ApiError>> {
            let filter_fields = filter_fields.clone();
            let scopes = scopes.clone();
            Box::pin(async move {
                let params = req.query();

                // 从白名单 + query params 构造 FilterItem 列表
                // 作用域由调用方显式声明；空作用域时完全跳过，SQL 与改造前一致
                let auth = req.auth()?;
                let mut filters = vec![FilterItem::is_null("deleted_at")];
                if !scopes.is_empty() {
                    filters.extend(scopes.to_filters(auth));
                }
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
    fn route_path(&self) -> &'static str {
        self.path
    }

    fn route_method(&self) -> &'static str {
        "GET"
    }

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
/// 自动处理软删过滤、归属作用域过滤、NotFound 判定、Model → DTO 转换。
///
/// **可见性等价**（ADR-059 决策 2）：作用域与同资源的 [`List`] 完全同源，
/// 列表不可见的资源按 ID 同样不可见；未命中一律 `404`（不以 403 区分「不存在」
/// 与「无权」，避免泄露资源存在性）。
pub struct Detail<E, Dto> {
    pub path: &'static str,
    pub description: &'static str,
    /// 归属作用域（由 [`Resource`] 单点声明后注入）
    scopes: AuthScopes,
    _phantom: PhantomData<(E, Dto)>,
}

impl<E, Dto> Detail<E, Dto> {
    /// **无默认构造**：作用域必须显式声明（`AuthScopes::none()` 表示有意不加）。
    ///
    /// 模块内可见：外部只能经 [`Resource`] 构造。
    fn with_scopes(scopes: AuthScopes) -> Self {
        Self {
            path: "/{id}",
            description: "查询单条详情",
            scopes,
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
            scopes: self.scopes.clone(),
            _phantom: PhantomData,
        }
    }
}

impl<E, Dto> EndpointRegister<AppState> for Detail<E, Dto>
where
    E: EntityTrait + SoftDeletableEntity + Send + Sync + 'static,
    E::Model: Send + Sync,
    E::Column: ColumnTrait + std::str::FromStr,
    <E::PrimaryKey as sea_orm::PrimaryKeyTrait>::ValueType: From<i64>,
    Dto: From<E::Model> + Serialize + Send + Sync + 'static,
{
    fn route_path(&self) -> &'static str {
        self.path
    }

    fn route_method(&self) -> &'static str {
        "GET"
    }

    fn register(&self, router: axum::Router<AppState>) -> axum::Router<AppState> {
        let scopes = self.scopes.clone();
        let handler = move |state: AppState,
                            req: Req<NoBody, NoQuery>|
              -> BoxFuture<'static, Result<Dto, ApiError>> {
            let scopes = scopes.clone();
            Box::pin(async move {
                let path: IdPath = req.path()?;
                // 归属判定所需的身份（不可见与不存在共用同一 NotFound 分支，故无 403）
                let auth = req.auth()?;

                // 定位：软删过滤 + 归属作用域过滤（空作用域时完全跳过，SQL 与改造前逐字一致）
                let mut select = E::find_by_id(path.id).filter(E::deleted_at_column().is_null());
                if !scopes.is_empty() {
                    select = select.apply_filters(&scopes.to_filters(auth))?;
                }

                // 未命中 = 不存在 或 不可见 → 404（不泄露存在性）
                let model = reader::one(&state.db, select)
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
    fn route_path(&self) -> &'static str {
        self.path
    }

    fn route_method(&self) -> &'static str {
        "GET"
    }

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
    fn route_path(&self) -> &'static str {
        self.path
    }

    fn route_method(&self) -> &'static str {
        "POST"
    }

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
    fn route_path(&self) -> &'static str {
        self.path
    }

    fn route_method(&self) -> &'static str {
        "POST"
    }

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
///
/// **必须先定位成功才动手**（ADR-059 决策 5）：归属作用域加在定位查询上，
/// 未命中即 `404`，不会走到 `operator::update`——越权写不可逆，这是该决策的核心价值。
pub struct Update<E, B, Dto>
where
    E: EntityTrait,
{
    pub path: &'static str,
    pub description: &'static str,
    /// 归属作用域（由 [`Resource`] 单点声明后注入）
    scopes: AuthScopes,
    apply: Arc<dyn Fn(E::Model, &AuthUser, &B) -> E::ActiveModel + Send + Sync>,
    _phantom: PhantomData<Dto>,
}

impl<E, B, Dto> Update<E, B, Dto>
where
    E: EntityTrait,
{
    /// **无默认构造**：作用域必须显式声明（`AuthScopes::none()` 表示有意不加）。
    ///
    /// 模块内可见：外部只能经 [`Resource::update`] 构造（作用域由资源注入）。
    /// `apply` 闭包语义与改造前一致：`(Model, &AuthUser, &RequestBody) -> ActiveModel`，
    /// 调用方在其中根据 Option 字段决定哪些需要 Set。
    fn with_scopes(
        scopes: AuthScopes,
        apply: impl Fn(E::Model, &AuthUser, &B) -> E::ActiveModel + Send + Sync + 'static,
    ) -> Self {
        Self {
            path: "/{id}",
            description: "更新资源",
            scopes,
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
            scopes: self.scopes.clone(),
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
    E::Column: ColumnTrait + std::str::FromStr,
    <E::PrimaryKey as sea_orm::PrimaryKeyTrait>::ValueType: From<i64>,
    B: DeserializeOwned + Send + Sync + 'static,
    Dto: From<E::Model> + Serialize + Send + Sync + 'static,
{
    fn route_path(&self) -> &'static str {
        self.path
    }

    fn route_method(&self) -> &'static str {
        "PUT"
    }

    fn register(&self, router: axum::Router<AppState>) -> axum::Router<AppState> {
        let apply = Arc::clone(&self.apply);
        let scopes = self.scopes.clone();
        let handler = move |state: AppState,
                            req: Req<B, NoQuery>|
              -> BoxFuture<'static, Result<Dto, ApiError>> {
            let apply = Arc::clone(&apply);
            let scopes = scopes.clone();
            Box::pin(async move {
                let path: IdPath = req.path()?;
                let body = req.body();
                let auth = req.auth()?;

                // 定位：软删过滤 + 归属作用域过滤；未命中 = 不存在 或 不可见 → 404
                let mut select = E::find_by_id(path.id).filter(E::deleted_at_column().is_null());
                if !scopes.is_empty() {
                    select = select.apply_filters(&scopes.to_filters(auth))?;
                }
                let model = reader::one(&state.db, select)
                    .await?
                    .ok_or_else(|| ApiError::NotFound(format!("资源 {} 不存在", path.id)))?;

                // 定位成功才执行更新（闭包内不得再补归属判断，否则会引入 403 分支）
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
    fn route_path(&self) -> &'static str {
        self.path
    }

    fn route_method(&self) -> &'static str {
        "PUT"
    }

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
///
/// **定位失败即 `404`，绝不落到 `soft_delete` / `delete`**（ADR-059 决策 5）：
/// 越权删除不可逆，这是本批闭合的最高价值项。
pub struct Delete<E, Dto> {
    pub path: &'static str,
    pub description: &'static str,
    /// 归属作用域（由 [`Resource`] 单点声明后注入）
    scopes: AuthScopes,
    soft_delete: bool,
    _phantom: PhantomData<(E, Dto)>,
}

impl<E, Dto> Delete<E, Dto> {
    /// **无默认构造**：作用域必须显式声明（`AuthScopes::none()` 表示有意不加）。
    ///
    /// 模块内可见：外部只能经 [`Resource::delete`] 构造；默认软删。
    fn with_scopes(scopes: AuthScopes) -> Self {
        Self {
            path: "/{id}",
            description: "删除资源",
            scopes,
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
            scopes: self.scopes.clone(),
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
    E::Column: ColumnTrait + std::str::FromStr,
    <E::PrimaryKey as sea_orm::PrimaryKeyTrait>::ValueType: From<i64>,
    Dto: From<E::Model> + Serialize + Send + Sync + 'static,
{
    fn route_path(&self) -> &'static str {
        self.path
    }

    fn route_method(&self) -> &'static str {
        "DELETE"
    }

    fn register(&self, router: axum::Router<AppState>) -> axum::Router<AppState> {
        let scopes = self.scopes.clone();
        let soft_delete = self.soft_delete;
        let handler = move |state: AppState,
                            req: Req<NoBody, NoQuery>|
              -> BoxFuture<'static, Result<Dto, ApiError>> {
            let scopes = scopes.clone();
            Box::pin(async move {
                let path: IdPath = req.path()?;
                let auth = req.auth()?;

                // 定位：软删过滤 + 归属作用域过滤；未命中 = 不存在 或 不可见 → 404
                let mut select = E::find_by_id(path.id).filter(E::deleted_at_column().is_null());
                if !scopes.is_empty() {
                    select = select.apply_filters(&scopes.to_filters(auth))?;
                }
                let model = reader::one(&state.db, select)
                    .await?
                    .ok_or_else(|| ApiError::NotFound(format!("资源 {} 不存在", path.id)))?;

                // 定位成功才执行删除（越权删除不可逆）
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
    fn route_path(&self) -> &'static str {
        self.path
    }

    fn route_method(&self) -> &'static str {
        "DELETE"
    }

    fn to_doc(&self, tag: &str, path_prefix: &str) -> DocEntry {
        let handler = move |_: AppState, _: Req<NoBody, NoQuery>|
              -> BoxFuture<'static, Result<Dto, ApiError>> {
            Box::pin(async { Err::<Dto, ApiError>(ApiError::NotFound("doc-only".into())) })
        };
        let ep = Endpoint::new(self.path, "DELETE", self.description, handler);
        ep.to_doc(tag, path_prefix)
    }
}
