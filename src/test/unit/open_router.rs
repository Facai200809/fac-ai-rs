//! 开放子集路由清单与开放面 OpenAPI 断言（ADR-057 决策 3 / 4，plan 057-058 步骤 07）。
//!
//! 本文件是**对外开放面的守门测试**：
//! - 进程内实际挂载的端点（`route_paths()`）必须**精确等于** [`OPEN_ENDPOINTS`]（无多、无少）
//! - 交付外部平台的 spec（[`build_openapi_open`]）必须与实际路由逐条对应
//! - 管理面路径在开放子集里**一条都不能有**
//!
//! 不构造 `AppState`（无需活体 DB）：既有静态装配断言，spec 生成也是纯函数。

use std::collections::BTreeSet;

use utoipa::openapi::path::{PathItem, PathsMap};

use crate::gateway::AppState;
use crate::gateway::handler::Namespace;
use crate::gateway::router::{
    OPEN_ENDPOINTS, RouterAssembly, build_openapi_open, normalize_route_path, select_namespaces,
};

/// 开放子集里 conversation 的实际挂载清单（排序）。
fn open_conversation_routes() -> Vec<(&'static str, &'static str)> {
    let ns: Vec<Namespace<AppState>> = select_namespaces(&RouterAssembly::open_subset());
    ns.iter()
        .find(|n| n.path_prefix == "/conversation")
        .expect("开放子集必须含 /conversation")
        .route_paths()
}

/// 从 [`OPEN_ENDPOINTS`] 派生 conversation 的期望清单（**独立于实现再算一遍**）。
fn expected_conversation_routes() -> Vec<(&'static str, &'static str)> {
    let mut v: Vec<(&'static str, &'static str)> = OPEN_ENDPOINTS
        .iter()
        .filter_map(|(m, p)| {
            p.strip_prefix("/conversation")
                .map(|rest| (*m, rest))
        })
        .collect();
    v.sort();
    v
}

/// [`OPEN_ENDPOINTS`] 的路径集合（归一化 + 去重，升序）。
fn open_path_set() -> BTreeSet<String> {
    OPEN_ENDPOINTS
        .iter()
        .map(|(_, p)| normalize_route_path(p))
        .collect()
}

/// spec 里的 path 集合（剥掉 `/open/v1` 前缀后升序）。
fn spec_path_set(paths: &PathsMap<String, PathItem>) -> BTreeSet<String> {
    paths
        .keys()
        .map(|p| {
            p.strip_prefix("/open/v1")
                .expect("开放面 spec 的 path 必须带 /open/v1 前缀")
                .to_string()
        })
        .collect()
}

// ────────────────────────────────────────────────────────────────────
// OPEN_ENDPOINTS：唯一事实源
// ────────────────────────────────────────────────────────────────────

#[test]
fn 开放清单恰为8条端点() {
    assert_eq!(
        OPEN_ENDPOINTS.len(),
        8,
        "ADR-057 决策 4 的开放面是 8 类端点（README 验收不变量 3）"
    );
}

#[test]
fn 开放清单无重复条目() {
    let uniq: BTreeSet<(&str, &str)> = OPEN_ENDPOINTS.iter().copied().collect();
    assert_eq!(uniq.len(), OPEN_ENDPOINTS.len(), "开放清单不得有重复 (method, path)");
}

// ────────────────────────────────────────────────────────────────────
// 实际路由 = 开放清单（无多、无少）
// ────────────────────────────────────────────────────────────────────

#[test]
fn conversation实际挂载清单_精确等于开放清单派生结果() {
    // **本文件最关键的断言**：多一条 = 意外扩大公网攻击面；
    // 少一条 = 文档承诺的端点实际不存在（`only()` 静默过滤掉了它）
    assert_eq!(
        open_conversation_routes(),
        expected_conversation_routes(),
        "conversation 的开放端点应与 OPEN_ENDPOINTS 派生结果逐条相等"
    );
}

#[test]
fn conversation开放清单不含update与delete() {
    let routes = open_conversation_routes();
    for banned in [("PUT", "/{id}"), ("DELETE", "/{id}")] {
        assert!(
            !routes.contains(&banned),
            "决策 10：{banned:?} 不对外开放（写他人会话的风险由「不挂载」而非「校验」消除）"
        );
    }
}

#[test]
fn 开放清单路径均为非open前缀形式() {
    // OPEN_ENDPOINTS 是「进程内路由」的事实源；`/open/v1` 前缀在装配与 spec 生成时才加，
    // 写进常量会导致前缀被拼两次（`/open/v1/open/v1/...`）
    for (_, p) in OPEN_ENDPOINTS {
        assert!(!p.starts_with("/open"), "{p} 不应自带 /open 前缀");
        assert!(p.starts_with('/'), "{p} 应以 / 开头");
    }
}

// ────────────────────────────────────────────────────────────────────
// 路径归一化
// ────────────────────────────────────────────────────────────────────

#[test]
fn 归一化_通配段转为openapi路径参数() {
    assert_eq!(
        normalize_route_path("/media/{conversation_id}/{*path}"),
        "/media/{conversation_id}/{path}"
    );
}

#[test]
fn 归一化_无通配段时原样返回() {
    assert_eq!(normalize_route_path("/conversation/list"), "/conversation/list");
}

#[test]
fn 归一化_幂等() {
    let once = normalize_route_path("/media/{conversation_id}/{*path}");
    assert_eq!(normalize_route_path(&once), once, "归一化应幂等（可重复施加）");
}

// ────────────────────────────────────────────────────────────────────
// build_openapi_open：交付外部平台的 spec
// ────────────────────────────────────────────────────────────────────

#[test]
fn 开放spec路径集合_与开放清单一致() {
    let spec = build_openapi_open();
    assert_eq!(
        spec_path_set(&spec.paths.paths),
        open_path_set(),
        "spec 的 path 集合应与 OPEN_ENDPOINTS 归一化后一致（无多、无少）"
    );
}

#[test]
fn 开放spec含media且已归一化() {
    // 不归一化的后果不是报错而是**静默丢文档**：过滤不中 → spec 里没有 /media 条目
    let spec = build_openapi_open();
    assert!(
        spec.paths
            .paths
            .contains_key("/open/v1/media/{conversation_id}/{path}"),
        "spec 应含归一化后的 /media 路径；实际：{:?}",
        spec.paths.paths.keys().collect::<Vec<_>>()
    );
}

#[test]
fn 开放spec路径一律带open前缀() {
    for p in build_openapi_open().paths.paths.keys() {
        assert!(p.starts_with("/open/v1/"), "{p} 应带 /open/v1 前缀");
    }
}

#[test]
fn 开放spec_conversation详情只有get() {
    let spec = build_openapi_open();
    let item = spec
        .paths
        .paths
        .get("/open/v1/conversation/{id}")
        .expect("spec 应含 /conversation/{id}");
    assert!(item.get.is_some(), "GET 详情应开放（决策 10）");
    assert!(item.put.is_none(), "PUT 不应出现在开放 spec 里");
    assert!(item.delete.is_none(), "DELETE 不应出现在开放 spec 里");
}

#[test]
fn 开放spec_not含管理面路径() {
    let spec = build_openapi_open();
    let paths = spec_path_set(&spec.paths.paths);
    for banned in ["/user/list", "/llm/all", "/app-key/list", "/tenant/list", "/skill/list"] {
        assert!(!paths.contains(banned), "开放 spec 不得含管理面路径 {banned}");
    }
}

#[test]
fn 开放spec鉴权元数据改写为tenant_key() {
    let spec = build_openapi_open();
    let mut checked = 0;

    for item in spec.paths.paths.values() {
        for op in [
            item.get.as_ref(),
            item.put.as_ref(),
            item.post.as_ref(),
            item.delete.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            // 开放面不认 bearer JWT；沿用全量标注会把集成方引向错误的认证方式
            // （`SecurityRequirement` 未实现 Debug，故用 is_none 而非 assert_eq）
            assert!(
                op.security.is_none(),
                "开放 spec 的 operation 不应带 bearer_jwt security"
            );
            let ext = op
                .extensions
                .as_ref()
                .and_then(|e| e.get("x-auth"))
                .unwrap_or_else(|| panic!("开放 spec 的每个 operation 都应带 x-auth"));
            assert_eq!(ext, &serde_json::json!("tenant_key"));
            checked += 1;
        }
    }

    assert_eq!(checked, OPEN_ENDPOINTS.len(), "每个开放端点都应有对应 operation");
}

#[test]
fn 开放spec_tags只含开放面用到的分组() {
    let spec = build_openapi_open();
    let tag_names: Vec<String> = spec
        .tags
        .as_ref()
        .map(|ts| ts.iter().map(|t| t.name.clone()).collect())
        .unwrap_or_default();

    assert!(!tag_names.is_empty(), "开放 spec 应保留开放面用到的 tag");
    for banned in ["llm", "tenant", "user", "app-key", "skill"] {
        assert!(
            !tag_names.iter().any(|t| t == banned),
            "交付文档不应出现无关分组 {banned}；实际：{tag_names:?}"
        );
    }
    // conversation 是开放面的主分组
    assert!(tag_names.iter().any(|t| t == "conversation"));
}
