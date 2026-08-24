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

use std::any::TypeId;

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
}

// ── Namespace ──

/// 命名空间：一组共享路径前缀的端点集合。
///
/// 同时管理路由注册和 OpenAPI 文档生成。
pub struct Namespace<S: AppStateTrait> {
    pub name: &'static str,
    pub description: &'static str,
    pub path_prefix: &'static str,
    /// 路由注册闭包
    registrars: Vec<Box<dyn Fn(Router<S>) -> Router<S> + Send + Sync>>,
    /// 文档生成信息
    doc_entries: Vec<Box<dyn EndpointDoc>>,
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
        self.doc_entries.push(Box::new(ep.clone()));
        self.registrars
            .push(Box::new(move |router: Router<S>| ep.register(router)));
        self
    }

    /// 将此命名空间下所有端点注册到父 Router 上。
    pub fn initialize(self, parent: Router<S>) -> Router<S> {
        let mut ns_router = Router::new();
        for reg in self.registrars {
            ns_router = reg(ns_router);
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
