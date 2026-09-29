//! 声明式 API 端点核心抽象。
//!
//! - [`Endpoint`]：声明式接口定义，单一 `new` 构造函数
//! - [`Req<Body, Query>`]：统一请求上下文，body / query 由框架进 handler 前自动反序列化，失败返回 422
//! - [`NoBody`] / [`NoQuery`]：标记类型，通过泛型特化实现不同组合的路由注册

use std::borrow::Cow;
use std::collections::HashMap;

use axum::body::Bytes;
use axum::extract::{Extension, Path, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{delete, get, patch, post, put};
use axum::Router;
use futures::future::BoxFuture;
use serde::de::DeserializeOwned;
use serde::Serialize;
use utoipa::{IntoParams, PartialSchema, ToSchema};

use crate::gateway::error::ApiError;
use crate::gateway::middleware::jwt::AuthUser;

// ── AppState 约束 ──

/// Gateway 应用状态约束（blanket impl）。
pub trait AppStateTrait: Clone + Send + Sync + 'static {}
impl<T: Clone + Send + Sync + 'static> AppStateTrait for T {}

// ── 标记类型 ──

/// 标记类型：无请求体（GET / DELETE）。
///
/// 不实现 `DeserializeOwned`，确保与带请求体的 impl 不冲突。
/// 实现 `PartialSchema` / `ToSchema`（返回空 schema），满足 `EndpointDoc` 约束。
pub struct NoBody;

impl PartialSchema for NoBody {
    fn schema() -> utoipa::openapi::RefOr<utoipa::openapi::schema::Schema> {
        utoipa::openapi::schema::empty().into()
    }
}

impl ToSchema for NoBody {
    fn name() -> Cow<'static, str> {
        Cow::Borrowed("NoBody")
    }
}

/// 标记类型：无查询参数。
///
/// 不实现 `DeserializeOwned`，确保与带查询参数的 impl 不冲突。
/// 实现 `IntoParams`（返回空 Vec），满足 `EndpointDoc` 约束。
pub struct NoQuery;

impl IntoParams for NoQuery {
    fn into_params(
        _: impl Fn() -> Option<utoipa::openapi::path::ParameterIn>,
    ) -> Vec<utoipa::openapi::path::Parameter> {
        Vec::new()
    }
}

// ── Req<Body, Query> ──

/// 统一请求上下文。
///
/// 泛型参数：
/// - `Body`：请求体类型（`NoBody` 表示无请求体）
/// - `Query`：查询参数类型（`NoQuery` 表示无查询参数）
///
/// 框架在调用 handler 之前已完成 body 和 query 的提取与反序列化。
/// Path 参数不自动提取，通过 `req.path::<T>()` 运行时按需提取。
pub struct Req<Body, Query> {
    path_params: HashMap<String, String>,
    query: Query,
    body: Body,
    /// 当前登录用户（由 JWT 中间件注入请求扩展，框架自动透传）。
    /// 公开端点（如登录）或未走认证中间件的请求为 `None`。
    auth: Option<AuthUser>,
}

impl<Body, Query> Req<Body, Query> {
    /// 获取已反序列化的请求体引用。
    pub fn body(&self) -> &Body {
        &self.body
    }

    /// 获取已反序列化的查询参数引用。
    pub fn query(&self) -> &Query {
        &self.query
    }

    /// 提取路径参数为指定类型（运行时提取，不做自动校验）。
    ///
    /// Path 参数不进泛型，由 handler 按需调用此方法提取。
    /// 失败返回 `ApiError::Validation`（→ 422）。
    pub fn path<T: DeserializeOwned>(&self) -> Result<T, ApiError> {
        let qs = serde_urlencoded::to_string(&self.path_params)
            .map_err(|e| ApiError::Internal(e.into()))?;
        Ok(serde_urlencoded::from_str(&qs)?)
    }

    /// 获取当前登录用户（需要认证）。
    ///
    /// 受保护端点调用；若请求未携带有效 token，返回 `Unauthorized`（→ 401）。
    pub fn auth(&self) -> Result<&AuthUser, ApiError> {
        self.auth
            .as_ref()
            .ok_or_else(|| ApiError::Unauthorized("未认证：缺少有效 token".into()))
    }

    /// 获取当前登录用户（可选，用于登录 / 注册等公开端点）。
    pub fn auth_opt(&self) -> Option<&AuthUser> {
        self.auth.as_ref()
    }

    /// 仅供测试：从原始字段构造 Req。
    #[cfg(test)]
    pub(crate) fn new_for_test(
        path_params: HashMap<String, String>,
        query: Query,
        body: Body,
    ) -> Self {
        Req {
            path_params,
            query,
            body,
            auth: None,
        }
    }
}

// ── 辅助函数 ──

/// 根据 Content-Type 从原始字节反序列化 body。
pub(crate) fn deserialize_body<Body: DeserializeOwned>(
    bytes: &Bytes,
    content_type: Option<&str>,
) -> Result<Body, ApiError> {
    match content_type {
        Some(ct) if ct.contains("application/x-www-form-urlencoded") => {
            Ok(serde_urlencoded::from_bytes(bytes)?)
        }
        _ => Ok(serde_json::from_slice(bytes)?),
    }
}

// ── handler 函数签名 trait ──

/// 统一 handler 签名：`Fn(S, Req<Body, Query>) -> BoxFuture<Result<Res, ApiError>>`
pub trait HandlerFn<S, Body, Query, Res>:
    Fn(S, Req<Body, Query>) -> BoxFuture<'static, Result<Res, ApiError>> + Send + Sync + Clone + 'static
{
}
impl<S, Body, Query, Res, F> HandlerFn<S, Body, Query, Res> for F where
    F: Fn(S, Req<Body, Query>) -> BoxFuture<'static, Result<Res, ApiError>>
        + Send
        + Sync
        + Clone
        + 'static,
{
}

// ── Endpoint ──

/// 声明式 API 端点。
///
/// 泛型参数：
/// - `S`: AppState 类型
/// - `Body`: 请求体类型（`NoBody` 表示无请求体）
/// - `Query`: 查询参数类型（`NoQuery` 表示无查询参数）
/// - `Res`: 响应体类型
/// - `F`: handler 函数
pub struct Endpoint<S, Body, Query, Res, F> {
    pub path: &'static str,
    pub method: &'static str,
    pub handler: F,
    pub description: &'static str,
    pub request_schema: std::marker::PhantomData<Body>,
    pub response_schema: std::marker::PhantomData<Res>,
    _query: std::marker::PhantomData<Query>,
    _state: std::marker::PhantomData<S>,
}

/// 手动实现 Clone（只要求 `F: Clone`，不要求 Body/Query/Res/S 实现 Clone）。
impl<S, Body, Query, Res, F> Clone for Endpoint<S, Body, Query, Res, F>
where
    F: Clone,
{
    fn clone(&self) -> Self {
        Self {
            path: self.path,
            method: self.method,
            handler: self.handler.clone(),
            description: self.description,
            request_schema: std::marker::PhantomData,
            response_schema: std::marker::PhantomData,
            _query: std::marker::PhantomData,
            _state: std::marker::PhantomData,
        }
    }
}

/// 单一构造函数，适用于所有 HTTP 方法和所有 Body/Query 组合。
impl<S, Body, Query, Res, F> Endpoint<S, Body, Query, Res, F>
where
    S: AppStateTrait,
    Body: Send + Sync + 'static,
    Query: Send + Sync + 'static,
    Res: Serialize + Send + Sync + 'static,
    F: HandlerFn<S, Body, Query, Res>,
{
    pub const fn new(
        path: &'static str,
        method: &'static str,
        description: &'static str,
        handler: F,
    ) -> Self {
        Self {
            path,
            method,
            handler,
            description,
            request_schema: std::marker::PhantomData,
            response_schema: std::marker::PhantomData,
            _query: std::marker::PhantomData,
            _state: std::marker::PhantomData,
        }
    }
}

// ── 内部方法：_handle ──

impl<S, Body, Query, Res, F> Endpoint<S, Body, Query, Res, F>
where
    S: AppStateTrait,
    Body: Send + Sync + 'static,
    Query: Send + Sync + 'static,
    Res: Serialize + Send + Sync + 'static,
    F: HandlerFn<S, Body, Query, Res>,
{
    async fn _handle(state: State<S>, req: Req<Body, Query>, handler: F) -> Response {
        match handler(state.0, req).await {
            Ok(res) => (StatusCode::OK, Json(res)).into_response(),
            Err(e) => e.into_response(),
        }
    }
}

// ── EndpointRegister trait ──

/// Endpoint 注册 trait（让 Group 能统一存储不同泛型参数的 Endpoint）。
///
/// 除注册路由外，还暴露 `(method, path)` 元数据：`Namespace::only()` 需要「按 (method, path)
/// 挑端点」来构造开放子集（ADR-057 决策 4），而 registrar 本身是无元数据的闭包，
/// 故元数据必须由 trait 显式提供。
pub trait EndpointRegister<S: AppStateTrait> {
    fn register(&self, router: Router<S>) -> Router<S>;

    /// 该端点相对 Namespace 前缀的路径（如 `"/create"` / `"/{id}"`）。
    fn route_path(&self) -> &'static str;

    /// HTTP 方法（如 `"POST"` / `"GET"`）——同一路径下用来区分不同端点
    /// （`/conversation/{id}` 上同时挂着 GET / PUT / DELETE）。
    fn route_method(&self) -> &'static str;
}

// ── impl 1/4：NoBody + NoQuery ──

impl<S, Res, F> EndpointRegister<S> for Endpoint<S, NoBody, NoQuery, Res, F>
where
    S: AppStateTrait,
    Res: Serialize + Send + Sync + 'static,
    F: HandlerFn<S, NoBody, NoQuery, Res>,
{
    fn register(&self, router: Router<S>) -> Router<S> {
        let h = self.handler.clone();
        let axum_handler = move |state: State<S>,
                                Path(path_map): Path<HashMap<String, String>>,
                                auth: Option<Extension<AuthUser>>| {
            let handler = h.clone();
            async move {
                let req = Req {
                    path_params: path_map,
                    query: NoQuery,
                    body: NoBody,
                    auth: auth.map(|e| e.0),
                };
                Self::_handle(state, req, handler).await
            }
        };
        let mr = match self.method {
            "GET" => get(axum_handler),
            "POST" => post(axum_handler),
            "PUT" => put(axum_handler),
            "DELETE" => delete(axum_handler),
            m => panic!("无请求体 Endpoint 仅支持 GET/POST/PUT/DELETE，得到: {m}"),
        };
        router.route(self.path, mr)
    }

    fn route_path(&self) -> &'static str {
        self.path
    }

    fn route_method(&self) -> &'static str {
        self.method
    }
}

// ── impl 2/4：NoBody + Query ──

impl<S, Q, Res, F> EndpointRegister<S> for Endpoint<S, NoBody, Q, Res, F>
where
    S: AppStateTrait,
    Q: DeserializeOwned + Send + Sync + 'static,
    Res: Serialize + Send + Sync + 'static,
    F: HandlerFn<S, NoBody, Q, Res>,
{
    fn register(&self, router: Router<S>) -> Router<S> {
        let h = self.handler.clone();
        let axum_handler = move |state: State<S>,
                                Path(path_map): Path<HashMap<String, String>>,
                                uri: Uri,
                                auth: Option<Extension<AuthUser>>| {
            let handler = h.clone();
            async move {
                let raw_query = uri.query().unwrap_or("");
                let query = match serde_urlencoded::from_str::<Q>(raw_query) {
                    Ok(q) => q,
                    Err(e) => return ApiError::from(e).into_response(),
                };
                let req = Req {
                    path_params: path_map,
                    query,
                    body: NoBody,
                    auth: auth.map(|e| e.0),
                };
                Self::_handle(state, req, handler).await
            }
        };
        let mr = match self.method {
            "GET" => get(axum_handler),
            "DELETE" => delete(axum_handler),
            m => panic!("无请求体 Endpoint 仅支持 GET/DELETE，得到: {m}"),
        };
        router.route(self.path, mr)
    }

    fn route_path(&self) -> &'static str {
        self.path
    }

    fn route_method(&self) -> &'static str {
        self.method
    }
}

// ── impl 3/4：Body + NoQuery ──

impl<S, B, Res, F> EndpointRegister<S> for Endpoint<S, B, NoQuery, Res, F>
where
    S: AppStateTrait,
    B: DeserializeOwned + Send + Sync + 'static,
    Res: Serialize + Send + Sync + 'static,
    F: HandlerFn<S, B, NoQuery, Res>,
{
    fn register(&self, router: Router<S>) -> Router<S> {
        let h = self.handler.clone();
        let axum_handler = move |state: State<S>,
                                 Path(path_map): Path<HashMap<String, String>>,
                                 headers: HeaderMap,
                                 auth: Option<Extension<AuthUser>>,
                                 body: Bytes| {
            let handler = h.clone();
            async move {
                let content_type = headers
                    .get(axum::http::header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok());
                let body = match deserialize_body::<B>(&body, content_type) {
                    Ok(v) => v,
                    Err(e) => return e.into_response(),
                };
                let req = Req {
                    path_params: path_map,
                    query: NoQuery,
                    body,
                    auth: auth.map(|e| e.0),
                };
                Self::_handle(state, req, handler).await
            }
        };
        let mr = match self.method {
            "POST" => post(axum_handler),
            "PUT" => put(axum_handler),
            "PATCH" => patch(axum_handler),
            m => panic!("带请求体 Endpoint 仅支持 POST/PUT/PATCH，得到: {m}"),
        };
        router.route(self.path, mr)
    }

    fn route_path(&self) -> &'static str {
        self.path
    }

    fn route_method(&self) -> &'static str {
        self.method
    }
}

// ── impl 4/4：Body + Query ──

impl<S, B, Q, Res, F> EndpointRegister<S> for Endpoint<S, B, Q, Res, F>
where
    S: AppStateTrait,
    B: DeserializeOwned + Send + Sync + 'static,
    Q: DeserializeOwned + Send + Sync + 'static,
    Res: Serialize + Send + Sync + 'static,
    F: HandlerFn<S, B, Q, Res>,
{
    fn register(&self, router: Router<S>) -> Router<S> {
        let h = self.handler.clone();
        let axum_handler = move |state: State<S>,
                                 Path(path_map): Path<HashMap<String, String>>,
                                 uri: Uri,
                                 headers: HeaderMap,
                                 auth: Option<Extension<AuthUser>>,
                                 body: Bytes| {
            let handler = h.clone();
            async move {
                let raw_query = uri.query().unwrap_or("");
                let query = match serde_urlencoded::from_str::<Q>(raw_query) {
                    Ok(q) => q,
                    Err(e) => return ApiError::from(e).into_response(),
                };
                let content_type = headers
                    .get(axum::http::header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok());
                let body = match deserialize_body::<B>(&body, content_type) {
                    Ok(v) => v,
                    Err(e) => return e.into_response(),
                };
                let req = Req {
                    path_params: path_map,
                    query,
                    body,
                    auth: auth.map(|e| e.0),
                };
                Self::_handle(state, req, handler).await
            }
        };
        let mr = match self.method {
            "POST" => post(axum_handler),
            "PUT" => put(axum_handler),
            m => panic!("带请求体 Endpoint 仅支持 POST/PUT，得到: {m}"),
        };
        router.route(self.path, mr)
    }

    fn route_path(&self) -> &'static str {
        self.path
    }

    fn route_method(&self) -> &'static str {
        self.method
    }
}
