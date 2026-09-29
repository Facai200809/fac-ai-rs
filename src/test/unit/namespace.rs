//! `gateway::handler::namespace` 模块单元测试。
//!
//! 聚焦纯逻辑：
//! - `extract_path_params`：从路由字符串提取 `{xxx}` path 参数
//! - `is_nobody` / `is_noquery`：运行时类型判断
//! - `Namespace::only` / `route_paths`：端点子集过滤与清单自省
//!   （ADR-057 决策 4，plan 057-058 步骤 03）

use futures::future::BoxFuture;

use crate::gateway::AppState;
use crate::gateway::error::ApiError;
use crate::gateway::handler::endpoint::NoBody;
use crate::gateway::handler::namespace::{extract_path_params, is_nobody, is_noquery};
use crate::gateway::handler::{Endpoint, Namespace, NoQuery, Req};

// ── extract_path_params 测试 ──

#[test]
fn 路径参数_单个参数提取() {
    let params = extract_path_params("/users/{id}");
    assert_eq!(params.len(), 1);
    assert_eq!(params[0].name, "id");
}

#[test]
fn 路径参数_多个参数提取() {
    let params = extract_path_params("/users/{user_id}/messages/{msg_id}");
    assert_eq!(params.len(), 2);
    assert_eq!(params[0].name, "user_id");
    assert_eq!(params[1].name, "msg_id");
}

#[test]
fn 路径参数_无参数返回空列表() {
    let params = extract_path_params("/api/tenants");
    assert!(params.is_empty());
}

#[test]
fn 路径参数_连续花括号不产生空参数() {
    let params = extract_path_params("/api/{}");
    // 空参数名应被跳过
    assert!(params.is_empty());
}

#[test]
fn 路径参数_参数位于路径各位置均可提取() {
    let params = extract_path_params("/{tenant}/users/{user_id}/settings");
    assert_eq!(params.len(), 2);
    assert_eq!(params[0].name, "tenant");
    assert_eq!(params[1].name, "user_id");
}

// ── is_nobody / is_noquery 测试 ──

#[test]
fn is_nobody_对标记类型返回true() {
    assert!(is_nobody::<NoBody>());
}

#[test]
fn is_nobody_对其他类型返回false() {
    assert!(!is_nobody::<String>());
    assert!(!is_nobody::<i64>());
}

#[test]
fn is_noquery_对标记类型返回true() {
    assert!(is_noquery::<crate::gateway::handler::NoQuery>());
}

#[test]
fn is_noquery_对其他类型返回false() {
    assert!(!is_noquery::<String>());
    assert!(!is_noquery::<i64>());
}

// ────────────────────────────────────────────────────────────────────
// Namespace::only / route_paths（ADR-057 决策 4，步骤 03）
// ────────────────────────────────────────────────────────────────────

/// 测试用空 handler：返回值不参与断言，只为满足 `HandlerFn` 约束。
fn noop(
    _state: AppState,
    _req: Req<NoBody, NoQuery>,
) -> BoxFuture<'static, Result<String, ApiError>> {
    Box::pin(async { Ok(String::new()) })
}

/// 构造一个含 5 个端点的测试 Namespace（形态对齐 `conversation::group()`）：
/// `/list`、`/{id}` GET、`/create`、`/{id}` PUT、`/{id}` DELETE。
fn test_namespace() -> Namespace<AppState> {
    Namespace::new("test", "测试命名空间", "/test")
        .endpoint(Endpoint::new("/list", "GET", "列表", noop))
        .endpoint(Endpoint::new("/{id}", "GET", "详情", noop))
        .endpoint(Endpoint::new("/create", "POST", "创建", noop))
        .endpoint(Endpoint::new("/{id}", "PUT", "更新", noop))
        .endpoint(Endpoint::new("/{id}", "DELETE", "删除", noop))
}

/// 开放子集白名单（与 `conversation` 的三条同形）。
const OPEN_WHITELIST: &[(&str, &str)] = &[("POST", "/create"), ("GET", "/list"), ("GET", "/{id}")];

#[test]
fn route_paths_未过滤时返回全部端点并按path排序() {
    // 排序键是 `(method, path)` 元组的字典序——同方法下按 path 字符串比较，
    // 故 `/list` 排在 `/{id}` 之前（'l' = 0x6C < '{' = 0x7B）
    assert_eq!(
        test_namespace().route_paths(),
        vec![
            ("DELETE", "/{id}"),
            ("GET", "/list"),
            ("GET", "/{id}"),
            ("POST", "/create"),
            ("PUT", "/{id}"),
        ],
        "同一路径的多个方法应全部列出（按 method 升序）"
    );
}

#[test]
fn only_白名单外端点在实例中不存在() {
    let ns = test_namespace().only(OPEN_WHITELIST);
    assert_eq!(
        ns.route_paths(),
        vec![("GET", "/list"), ("GET", "/{id}"), ("POST", "/create")],
        "未列出的端点必须**不存在**（既无路由也无文档）"
    );
}

#[test]
fn only_同一路径下按方法精确区分() {
    // `/test/{id}` 上同时挂 GET / PUT / DELETE，只开放 GET——
    // 按 path 粒度过滤会误把 PUT/DELETE 一起带进开放面
    let ns = test_namespace().only(&[("GET", "/{id}")]);
    assert_eq!(ns.route_paths(), vec![("GET", "/{id}")]);
}

#[test]
fn only_空清单得到空namespace() {
    let ns = test_namespace().only(&[]);
    assert!(ns.route_paths().is_empty());
}

#[test]
fn only_清单含不存在端点时静默忽略() {
    // 设计要点 8：不 panic——未来 conversation 改名时不应让 open 进程起不来；
    // 但必须有可观测手段，故另有 `route_paths()` 供严格断言
    let ns = test_namespace().only(&[("GET", "/list"), ("GET", "/does-not-exist")]);
    assert_eq!(ns.route_paths(), vec![("GET", "/list")]);
}

#[test]
fn only_幂等() {
    let once = test_namespace().only(OPEN_WHITELIST);
    let twice = once.clone().only(OPEN_WHITELIST);
    assert_eq!(once.route_paths(), twice.route_paths());
}

#[test]
fn only_不改变namespace元信息() {
    let ns = test_namespace().only(OPEN_WHITELIST);
    assert_eq!(ns.name, "test");
    assert_eq!(ns.description, "测试命名空间");
    assert_eq!(ns.path_prefix, "/test", "白名单以路径前缀为键，过滤不得动前缀");
}

#[test]
fn only_后仍可继续追加端点() {
    // 与既有 builder 风格（`.endpoint()`）保持一致：consumer 返回 Self
    let ns = test_namespace()
        .only(&[("GET", "/list")])
        .endpoint(Endpoint::new("/extra", "POST", "追加", noop));
    assert_eq!(
        ns.route_paths(),
        vec![("GET", "/list"), ("POST", "/extra")],
        "过滤与追加都是 builder 链上的一步，顺序即语义"
    );
}

#[test]
fn clone_共享而非复制端点定义() {
    // `Namespace` 内部用 `Arc` 持有闭包与文档项：克隆只增引用计数。
    // 这条断言的意义是「克隆后的实例仍然挂着同一批端点」——
    // 路由装配与 OpenAPI 生成正是各消费一份克隆。
    let base = test_namespace();
    let cloned = base.clone();
    assert_eq!(base.route_paths(), cloned.route_paths());
    assert_eq!(
        cloned.only(OPEN_WHITELIST).route_paths(),
        base.only(OPEN_WHITELIST).route_paths()
    );
}

#[test]
fn debug输出含端点清单() {
    // `RouterAssembly` derive 了 Debug，失败时要能一眼看出挂了哪些端点
    let text = format!("{:?}", test_namespace().only(OPEN_WHITELIST));
    assert!(text.contains("/test"), "应含路径前缀：{text}");
    assert!(text.contains("/create"), "应含端点清单：{text}");
}
