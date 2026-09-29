//! OpenAPI 文档生成 + 命名空间。
//!
//! [`EndpointDoc`] 利用泛型类型信息（[`utoipa::ToSchema`] / [`utoipa::IntoParams`]）
//! 程序化构建 OpenAPI Operation，无需 `#[utoipa::path]` 注解。
//! Path 参数从路由字符串（如 `/users/{id}`）自动提取，统一 string 类型。
//!
//! [`Namespace`] 管理一组共享路径前缀的端点，同时负责路由注册和文档生成。
//!
//! ```ignore
//! Namespace::new("message", "消息管理", "/message")
//!     .endpoint(Endpoint::new("/create", "POST", "创建消息", create_handler))
//!     .to_openapi();  // 生成 OpenApi spec
//! ```
//!
//! ## 端点子集（[`Namespace::only`]）
//!
//! `registrars` 与 `doc_entries` 都携带 `(method, path)` 元数据，故可以**白名单式**地
//! 只保留若干端点——路由与 OpenAPI 条目同步过滤。这是开放子集（ADR-057 决策 4）
//! 的实现手段：`/conversation` 只开放 `create` / `list` / `detail`。
//!
//! ## 为什么内部用 `Arc` 而非 `Box`
//!
//! `Namespace` 需要可克隆（路由装配与 OpenAPI 生成要各消费一次同一份装配清单，
//! 见 `router::RouterAssembly`）。而 `Box<dyn Fn>` / `Box<dyn EndpointDoc>` 不可克隆，
//! 故用 `Arc` 包裹——克隆的是引用计数，不是闭包本体，语义与 `Box` 完全一致。

use std::any::TypeId;
use std::sync::Arc;

use axum::Router;
use utoipa::openapi::content::Content;
use utoipa::openapi::path::{HttpMethod, Operation, OperationBuilder, ParameterBuilder, ParameterIn};
use utoipa::openapi::request_body::RequestBodyBuilder;
use utoipa::openapi::response::ResponseBuilder;
use utoipa::openapi::schema::{ComponentsBuilder, ObjectBuilder, Schema, Type};
use utoipa::openapi::tag::TagBuilder;
use utoipa::openapi::{InfoBuilder, OpenApiBuilder, PathsBuilder, Ref, RefOr, Required};
use utoipa::{IntoParams, ToSchema};

use crate::gateway::handler::endpoint::{
    AppStateTrait, Endpoint, EndpointRegister, HandlerFn, NoBody, NoQuery,
};

// ── 辅助函数 ──

/// 从路由字符串提取 path 参数（`{xxx}` 模式），统一 string 类型。
///
/// `/users/{id}/messages/{msg_id}` → 两个 Parameter，均为 string 类型。
pub(crate) fn extract_path_params(path: &str) -> Vec<utoipa::openapi::path::Parameter> {
    let mut params = Vec::new();
    let mut current = String::new();
    let mut in_brace = false;

    for ch in path.chars() {
        match ch {
            '{' => {
                in_brace = true;
                current.clear();
            }
            '}' if in_brace => {
                in_brace = false;
                if !current.is_empty() {
                    let param = ParameterBuilder::new()
                        .name(&current)
                        .parameter_in(ParameterIn::Path)
                        .required(Required::True)
                        .description(Some("路径参数"))
                        .schema(Some(
                            ObjectBuilder::new().schema_type(Type::String),
                        ))
                        .build();
                    params.push(param);
                }
                current.clear();
            }
            _ if in_brace => {
                current.push(ch);
            }
            _ => {}
        }
    }

    params
}

/// 运行时判断 `Body` 类型是否为 `NoBody`。
pub(crate) fn is_nobody<Body: 'static>() -> bool {
    TypeId::of::<Body>() == TypeId::of::<NoBody>()
}

/// 运行时判断 `Query` 类型是否为 `NoQuery`。
pub(crate) fn is_noquery<Query: 'static>() -> bool {
    TypeId::of::<Query>() == TypeId::of::<NoQuery>()
}

// ── OpenAPI 文档生成 ──

/// 单个端点的 OpenAPI 文档信息。
pub struct DocEntry {
    /// 完整路径（含 path_prefix），如 "/message/create"
    pub full_path: String,
    /// HTTP 方法
    pub method: HttpMethod,
    /// OpenAPI Operation
    pub operation: Operation,
    /// 需要注册到 components.schemas 的类型定义
    pub schemas: Vec<(String, RefOr<Schema>)>,
}

/// Endpoint 文档生成 trait。
///
/// 利用泛型类型信息（`Body: ToSchema`、`Query: IntoParams`、`Res: ToSchema`）
/// 程序化构建 OpenAPI Operation，无需 `#[utoipa::path]` 宏注解。
pub trait EndpointDoc: Send + Sync {
    /// 生成此端点的 OpenAPI 文档信息。
    ///
    /// - `tag`: 命名空间名称，用作 OpenAPI tag
    /// - `path_prefix`: 命名空间路径前缀
    fn to_doc(&self, tag: &str, path_prefix: &str) -> DocEntry;

    /// 该端点相对 Namespace 前缀的路径（与 [`EndpointRegister::route_path`] 同值）。
    ///
    /// [`EndpointRegister::route_path`]: crate::gateway::handler::endpoint::EndpointRegister::route_path
    fn route_path(&self) -> &'static str;

    /// HTTP 方法（与 [`EndpointRegister::route_method`] 同值）。
    ///
    /// [`EndpointRegister::route_method`]: crate::gateway::handler::endpoint::EndpointRegister::route_method
    fn route_method(&self) -> &'static str;
}

/// 单一 impl 覆盖所有 Body/Query 组合（NoBody/NoQuery 提供了空实现）。
impl<S, Body, Query, Res, F> EndpointDoc for Endpoint<S, Body, Query, Res, F>
where
    S: AppStateTrait,
    Body: ToSchema + Send + Sync + 'static,
    Query: IntoParams + Send + Sync + 'static,
    Res: ToSchema + Send + Sync + 'static,
    F: HandlerFn<S, Body, Query, Res>,
{
    fn to_doc(&self, tag: &str, path_prefix: &str) -> DocEntry {
        let full_path = format!("{path_prefix}{}", self.path);
        let method = match self.method {
            "GET" => HttpMethod::Get,
            "POST" => HttpMethod::Post,
            "PUT" => HttpMethod::Put,
            "PATCH" => HttpMethod::Patch,
            "DELETE" => HttpMethod::Delete,
            m => panic!("不支持的 HTTP 方法: {m}"),
        };

        let mut builder = OperationBuilder::new()
            .tag(tag)
            .description(Some(self.description));

        // Path 参数（从路由字符串自动提取，统一 string 类型）
        for param in extract_path_params(self.path) {
            builder = builder.parameter(param);
        }

        // Query 参数（非 NoQuery 时从 IntoParams 提取）
        if !is_noquery::<Query>() {
            let params = Query::into_params(|| Some(ParameterIn::Query));
            for p in params {
                builder = builder.parameter(p);
            }
        }

        // 请求体（非 NoBody 时从 ToSchema 提取）
        if !is_nobody::<Body>() {
            let body_content = Content::new(Some(Ref::from_schema_name(Body::name().as_ref())));
            let request_body = RequestBodyBuilder::new()
                .content("application/json", body_content)
                .required(Some(Required::True))
                .build();
            builder = builder.request_body(Some(request_body));
        }

        // 响应 200
        let res_content = Content::new(Some(Ref::from_schema_name(Res::name().as_ref())));
        let response = ResponseBuilder::new()
            .description("成功")
            .content("application/json", res_content)
            .build();
        builder = builder.response("200", response);

        // 响应 422（框架自动产生）
        builder = builder.response(
            "422",
            ResponseBuilder::new().description("参数反序列化失败").build(),
        );

        // 响应 500
        builder = builder.response(
            "500",
            ResponseBuilder::new().description("内部错误").build(),
        );

        // 收集 schema 定义
        let mut schemas = Vec::new();
        if !is_nobody::<Body>() {
            schemas.push((Body::name().into(), Body::schema()));
            Body::schemas(&mut schemas);
        }
        schemas.push((Res::name().into(), Res::schema()));
        Res::schemas(&mut schemas);

        DocEntry {
            full_path,
            method,
            operation: builder.build(),
            schemas,
        }
    }

    fn route_path(&self) -> &'static str {
        self.path
    }

    fn route_method(&self) -> &'static str {
        self.method
    }
}

// ── Namespace ──

/// 单个端点的路由注册项：闭包 + `(method, path)` 元数据。
///
/// 元数据是 [`Namespace::only`] 能按清单过滤的前提——`EndpointRegister` 本身是
/// 无元数据的闭包，闭包无法反查自己注册的是哪个端点。
struct Registrar<S: AppStateTrait> {
    /// 相对 Namespace 前缀的路径
    path: &'static str,
    /// HTTP 方法
    method: &'static str,
    /// 路由注册闭包（`Arc` 使 `Namespace` 可克隆，见模块头说明）
    f: Arc<dyn Fn(Router<S>) -> Router<S> + Send + Sync>,
}

impl<S: AppStateTrait> Clone for Registrar<S> {
    fn clone(&self) -> Self {
        Self {
            path: self.path,
            method: self.method,
            f: Arc::clone(&self.f),
        }
    }
}

/// 命名空间：一组共享路径前缀的端点集合。
///
/// 同时管理路由注册和 OpenAPI 文档生成。
pub struct Namespace<S: AppStateTrait> {
    pub name: &'static str,
    pub description: &'static str,
    pub path_prefix: &'static str,
    /// 路由注册项（带 `(method, path)` 元数据）
    registrars: Vec<Registrar<S>>,
    /// 文档生成信息
    doc_entries: Vec<Arc<dyn EndpointDoc>>,
}

/// 手写 `Clone`：只克隆 `Arc` 的引用计数，不克隆闭包与文档项本体。
///
/// 不 derive 的原因同 [`Registrar`]——derive 会引入 `S: Clone` 约束。
impl<S: AppStateTrait> Clone for Namespace<S> {
    fn clone(&self) -> Self {
        Self {
            name: self.name,
            description: self.description,
            path_prefix: self.path_prefix,
            registrars: self.registrars.clone(),
            doc_entries: self.doc_entries.clone(),
        }
    }
}

/// 手写 `Debug`：内部持有 `dyn Fn` / `dyn EndpointDoc`，`derive(Debug)` 无法处理。
///
/// 只输出可读的装配信息（含实际端点清单），足以支撑 `RouterAssembly` 的 `#[derive(Debug)]`
/// 与测试失败时的调试输出——这正是 `Debug` 在本项目里的实际用途。
impl<S: AppStateTrait> std::fmt::Debug for Namespace<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Namespace")
            .field("name", &self.name)
            .field("path_prefix", &self.path_prefix)
            .field("endpoints", &self.route_paths())
            .finish()
    }
}

impl<S: AppStateTrait> Namespace<S> {
    /// 创建命名空间。
    pub fn new(name: &'static str, description: &'static str, path_prefix: &'static str) -> Self {
        Self {
            name,
            description,
            path_prefix,
            registrars: Vec::new(),
            doc_entries: Vec::new(),
        }
    }

    /// 追加一个端点（Builder 风格，链式调用）。
    ///
    /// 同时注册路由和收集 OpenAPI 文档信息。
    pub fn endpoint<E>(mut self, ep: E) -> Self
    where
        E: EndpointRegister<S> + EndpointDoc + Clone + Send + Sync + 'static,
    {
        // 两个 trait 都有 route_path / route_method（同一端点的同一事实的两个观察面），
        // 泛型 `E` 同时约束二者，故必须用 UFCS 消歧
        let (path, method) = (
            EndpointRegister::route_path(&ep),
            EndpointRegister::route_method(&ep),
        );
        self.doc_entries.push(Arc::new(ep.clone()));
        self.registrars.push(Registrar {
            path,
            method,
            f: Arc::new(move |router: Router<S>| ep.register(router)),
        });
        self
    }

    /// 仅保留指定的 `(method, path)` 端点（路由与 OpenAPI 条目同步过滤）。
    ///
    /// 用途：开放子集（ADR-057 决策 4）需要从某个既有 Namespace 中只取若干端点
    /// ——例如 `/conversation` 只开放 create / list / detail，不开放 update / delete。
    ///
    /// 语义：
    /// - 过滤是**白名单**式的：未列出的端点在本 Namespace 实例中**不存在**（既无路由也无文档）
    /// - 未匹配任何端点时不报错（调用方可能在多平台复用同一 route 清单）——
    ///   由 [`Self::route_paths`] 供测试断言「实际挂载了哪些」
    /// - 消费 `self` 返回 `Self`，保持 builder 链式风格
    pub fn only(mut self, routes: &[(&'static str, &'static str)]) -> Self {
        // 归一到「方法大小写不敏感」不必要：路由方法在本项目内一律大写字面量，直接精确比对
        self.registrars.retain(|r| {
            routes
                .iter()
                .any(|(m, p)| *m == r.method && *p == r.path)
        });
        self.doc_entries.retain(|d| {
            routes
                .iter()
                .any(|(m, p)| *m == d.route_method() && *p == d.route_path())
        });
        self
    }

    /// 当前实例实际持有的 `(method, path)` 列表（按 `path` 升序、同路径按 `method` 升序稳定排序）。
    ///
    /// 供测试与 OpenAPI 生成核对「到底挂了哪些端点」——比 `only()` 内部报错更强：
    /// 报错只能发现「清单里有不存在的」，断言能同时发现「清单外多挂的」。
    pub fn route_paths(&self) -> Vec<(&'static str, &'static str)> {
        let mut routes: Vec<(&'static str, &'static str)> = self
            .registrars
            .iter()
            .map(|r| (r.method, r.path))
            .collect();
        routes.sort();
        routes
    }

    /// 将此命名空间下所有端点注册到父 Router 上。
    pub fn initialize(self, parent: Router<S>) -> Router<S> {
        let mut ns_router = Router::new();
        for reg in self.registrars {
            ns_router = (reg.f)(ns_router);
        }
        parent.nest(self.path_prefix, ns_router)
    }

    /// 生成此命名空间的 OpenAPI 文档。
    ///
    /// 启动时调用一次（或由 CLI `doc-gen` 调用），不依赖任何运行时状态。
    /// 多个 Namespace 的文档可通过 `OpenApi::merge` 合并。
    pub fn to_openapi(&self) -> utoipa::openapi::OpenApi {
        let mut paths_builder = PathsBuilder::new();
        let mut components_builder = ComponentsBuilder::new();

        for entry in &self.doc_entries {
            let doc = entry.to_doc(self.name, self.path_prefix);

            paths_builder = paths_builder.path(
                doc.full_path.clone(),
                utoipa::openapi::path::PathItem::new(doc.method, doc.operation),
            );

            for (name, schema) in doc.schemas {
                components_builder = components_builder.schema(name, schema);
            }
        }

        let tag = TagBuilder::new()
            .name(self.name)
            .description(Some(self.description))
            .build();

        OpenApiBuilder::new()
            .info(
                InfoBuilder::new()
                    .title(self.name)
                    .version("1.0.0")
                    .build(),
            )
            .paths(paths_builder.build())
            .components(Some(components_builder.build()))
            .tags(Some([tag]))
            .build()
    }
}
