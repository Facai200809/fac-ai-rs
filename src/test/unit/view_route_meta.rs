//! 声明式 View 的路由元数据断言（ADR-057 决策 4，plan 057-058 步骤 03）。
//!
//! 声明式 View 在注册时必须暴露正确的 `(method, path)`。它有两个**观察面**，
//! 任一处错值都是**静默**的（不报错、不编译失败、不影响其他测试通过）：
//!
//! - `EndpointRegister::route_path` / `route_method`：`Namespace::endpoint()` 据此填充
//!   路由元数据，`Namespace::only()` 的白名单过滤正是比对这份元数据
//!   → 错值 = 端点被误删 / 漏删（路由表凭空少了东西）
//! - `EndpointDoc::route_path` / `route_method`：`Namespace::only()` 据此**同步裁剪**
//!   OpenAPI 条目 → 错值 = 路由在但文档丢（交付外部平台的 spec 缺条目）
//!
//! 两个观察面对同一端点必须**同值**——`namespace.rs` 的 `endpoint()` 用 UFCS
//! （`EndpointRegister::route_path(&ep)`）消歧，正是因为它们同名。
//!
//! 不构造 `AppState`（其 `db` 字段需活体连接），故只做静态装配断言。

use crate::gateway::handler::business::conversation;
use crate::gateway::handler::endpoint::EndpointRegister;
use crate::gateway::handler::namespace::EndpointDoc;
use crate::gateway::handler::view::{AuthScopes, Resource};
use crate::gateway::router::{build_openapi, namespaces};
use crate::shared::models::chat::conversation as conversation_entity;
use crate::shared::schema::chat::Conversation;

/// 无作用域的 resource——本文件的关注点是路由元数据，与归属作用域无关。
fn resource() -> Resource {
    Resource::scoped(AuthScopes::none())
}

// ────────────────────────────────────────────────────────────────────
// View 面：两个观察面必须同值
// ────────────────────────────────────────────────────────────────────

#[test]
fn list_view元数据为get_list() {
    let v = resource().list::<conversation_entity::Entity, Conversation>();
    assert_eq!(EndpointRegister::route_path(&v), "/list");
    assert_eq!(EndpointRegister::route_method(&v), "GET");
    // 文档面须同值，否则 only() 会「路由留下、文档丢掉」
    assert_eq!(EndpointDoc::route_path(&v), "/list");
    assert_eq!(EndpointDoc::route_method(&v), "GET");
}

#[test]
fn detail_view元数据为get_id() {
    let v = resource().detail::<conversation_entity::Entity, Conversation>();
    assert_eq!(EndpointRegister::route_path(&v), "/{id}");
    assert_eq!(EndpointRegister::route_method(&v), "GET");
    assert_eq!(EndpointDoc::route_path(&v), "/{id}");
    assert_eq!(EndpointDoc::route_method(&v), "GET");
}

#[test]
fn delete_view元数据为delete_id() {
    let v = resource().delete::<conversation_entity::Entity, Conversation>();
    assert_eq!(EndpointRegister::route_path(&v), "/{id}");
    assert_eq!(EndpointRegister::route_method(&v), "DELETE");
    assert_eq!(EndpointDoc::route_path(&v), "/{id}");
    assert_eq!(EndpointDoc::route_method(&v), "DELETE");
}

// ────────────────────────────────────────────────────────────────────
// 装配面：Namespace 的实际端点清单（`EndpointRegister` 观察面的消费者）
// ────────────────────────────────────────────────────────────────────

#[test]
fn 全量装配conversation端点清单含四个声明式view() {
    let routes = namespaces()
        .into_iter()
        .find(|n| n.path_prefix == "/conversation")
        .expect("全量装配必须含 /conversation")
        .route_paths();

    assert_eq!(
        routes,
        vec![
            ("DELETE", "/{id}"), // View::Delete
            ("GET", "/list"),    // View::List
            ("GET", "/{id}"),    // View::Detail
            ("POST", "/create"), // 自定义 Endpoint（声明式 Create 承载不了异步归属校验，ADR-032）
            ("PUT", "/{id}"),    // View::Update
        ],
        "声明式 View 的元数据错值会让 only() 静默误删端点"
    );
}

#[test]
fn only白名单精确剔除声明式view_路由与文档同步() {
    let ns = conversation::group().only(&[("GET", "/list")]);

    // 路由面
    assert_eq!(
        ns.route_paths(),
        vec![("GET", "/list")],
        "白名单外的端点必须在 Namespace 实例中不存在"
    );

    // 文档面：必须同步裁剪——不同步就是「路由没了、文档还在」，交付 spec 会误导集成方
    let paths = build_openapi(&[ns]).paths;
    assert!(paths.paths.contains_key("/conversation/list"));
    assert!(
        !paths.paths.contains_key("/conversation/{id}"),
        "白名单外的端点文档必须同步移除"
    );
}
