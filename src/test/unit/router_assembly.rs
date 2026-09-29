//! `gateway::router` 装配参数化单元测试（ADR-057 决策 4 / 6，plan 057-058 步骤 03）。
//!
//! 本文件只做**静态装配断言**——不构造 `AppState`（其 `db` 字段需活体连接），
//! 因此不调 `build_router_with`，而是直接对 `select_namespaces()` 的产物断言：
//! 「选了哪些 Namespace」＋「每个 Namespace 里还剩哪些端点」。
//! 这比构造完整 Router 更精确（能发现「清单外多挂的」），也无需 DB。
//!
//! 覆盖：
//! - `RouterAssembly::full()` / `open_subset()` 的各开关取值（决策 4 的清单表）
//! - 全量装配：管理面 Namespace 齐全、且不被端点白名单误过滤（回归）
//! - 开放子集：只选 conversation 一个 Namespace（管理面**物理不存在**，决策 6）

use crate::gateway::AppState;
use crate::gateway::handler::Namespace;
use crate::gateway::router::{RouterAssembly, select_namespaces};

/// 提取 Namespace 清单的路径前缀（排序后便于比对）。
fn prefixes(ns: &[Namespace<AppState>]) -> Vec<&'static str> {
    let mut v: Vec<&'static str> = ns.iter().map(|n| n.path_prefix).collect();
    v.sort();
    v
}

/// 全量清单的路径前缀（装配参数化的对照基准）。
fn full_prefixes() -> Vec<&'static str> {
    prefixes(&select_namespaces(&RouterAssembly::full()))
}

// ────────────────────────────────────────────────────────────────────
// RouterAssembly 取值
// ────────────────────────────────────────────────────────────────────

#[test]
fn full_全开关为true且不限namespace() {
    let a = RouterAssembly::full();
    assert!(a.namespaces.is_none(), "full 应挂载全部 Namespace");
    assert!(a.endpoint_whitelist.is_empty(), "full 不应施加端点白名单");
    assert!(a.chat);
    assert!(a.chat_health, "全量面必须含 /chat/health（内部前端心跳）");
    assert!(a.skill_multipart);
    assert!(a.user_upload);
    assert!(a.agent_extras);
    assert!(a.media);
    assert!(a.models);
    assert!(a.swagger);
    assert!(a.global_auth_layer);
}

#[test]
fn open_subset_开关取值符合决策4清单() {
    let a = RouterAssembly::open_subset();
    assert!(a.chat, "对话主链路开放（决策 4）");
    assert!(!a.chat_health, "/chat/health 不进开放子集（决策 4 + 设计要点 3）");
    assert!(!a.skill_multipart, "技能上传不开放（决策 4）");
    assert!(a.user_upload, "POST /upload/{{conversation_id}} 开放（决策 4）");
    assert!(!a.agent_extras, "agent 列举不开放（决策 4 / 17）");
    assert!(a.media, "产物下载开放（决策 4）");
    assert!(!a.models, "/models 属内部面");
    assert!(!a.swagger, "开放面不挂 Swagger（决策 3：最小暴露）");
    assert!(!a.global_auth_layer, "开放面用独立中间件（决策 3 / 6）");
}

// ────────────────────────────────────────────────────────────────────
// 全量装配（回归）
// ────────────────────────────────────────────────────────────────────

#[test]
fn full_管理面namespace齐全() {
    let p = full_prefixes();
    for want in [
        "/user",
        "/group",
        "/tenant",
        "/llm",
        "/skill",
        "/mcp",
        "/agent",
        "/app-key",
        "/conversation",
        "/message",
        "/auth",
        "/access-log",
        "/agent-log",
        "/memory",
    ] {
        assert!(p.contains(&want), "全量装配应含 {want}，实际：{p:?}");
    }
}

#[test]
fn full_不施加端点白名单_端点清单与namespaces一致() {
    // 回归：参数化改造不得改变全量面的端点集合
    let selected = select_namespaces(&RouterAssembly::full());
    let raw = crate::gateway::router::namespaces();

    assert_eq!(
        prefixes(&selected),
        prefixes(&raw),
        "全量装配的 Namespace 清单应与 namespaces() 一致"
    );

    for (sel, base) in selected.iter().zip(raw.iter()) {
        assert_eq!(
            sel.route_paths(),
            base.route_paths(),
            "{} 的端点不应被过滤",
            sel.path_prefix
        );
        assert!(
            !sel.route_paths().is_empty(),
            "{} 不应为空（空即说明白名单误命中）",
            sel.path_prefix
        );
    }
}

// ────────────────────────────────────────────────────────────────────
// 开放子集：管理面物理不存在
// ────────────────────────────────────────────────────────────────────

#[test]
fn open_subset_只含conversation一个namespace() {
    let selected = select_namespaces(&RouterAssembly::open_subset());
    assert_eq!(
        prefixes(&selected),
        vec!["/conversation"],
        "开放子集只应挂载 conversation（决策 4 / 6）"
    );
}

#[test]
fn open_subset_不含任何管理面路径() {
    let selected = select_namespaces(&RouterAssembly::open_subset());
    let p = prefixes(&selected);
    for banned in [
        "/user",
        "/group",
        "/tenant",
        "/llm",
        "/skill",
        "/mcp",
        "/agent",
        "/app-key",
        "/access-log",
        "/agent-log",
        "/auth",
        "/message",
        "/memory",
    ] {
        assert!(
            !p.contains(&banned),
            "开放子集 MUST NOT 挂载 {banned}——管理面在此进程内物理不存在（决策 6）"
        );
    }
}

#[test]
fn open_subset_endpoint_whitelist从OPEN_ENDPOINTS派生() {
    let a = RouterAssembly::open_subset();
    assert_eq!(a.endpoint_whitelist.len(), 1, "只对 conversation 施加白名单");
    assert_eq!(a.endpoint_whitelist[0].0, "/conversation");
    // 清单内容由步骤 07 的 OPEN_ENDPOINTS 派生，不手写第二份——
    // 严格比对见 `src/test/unit/open_router.rs`
    assert_eq!(a.endpoint_whitelist[0].1.len(), 3);
}
