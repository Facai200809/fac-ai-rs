//! `gateway::spec_auth` 模块测试——gen-doc 鉴权元数据附加（方案 A，ADR-029）。
//!
//! 覆盖：`classify_path` 四分支 + 前缀边界；`annotate_auth` 全量标注 /
//! securitySchemes 幂等 / 既有内容不被破坏（纯追加回归保护）。

use utoipa::openapi::path::{HttpMethod, Operation, PathItem};
use utoipa::openapi::security::SecurityRequirement;
use utoipa::openapi::{InfoBuilder, OpenApi, OpenApiBuilder, Paths};

use crate::gateway::spec_auth::{annotate_auth, classify_path};

// ── classify_path 四分支 ──

#[test]
fn classify_path_四分支() {
    assert_eq!(classify_path("/auth/login"), "public");
    assert_eq!(classify_path("/tenant"), "super_admin");
    assert_eq!(classify_path("/user/{id}"), "admin");
    assert_eq!(classify_path("/message/create"), "jwt");
}

#[test]
fn classify_path_前缀边界与运行时一致() {
    // /chat/health 不以 /health 开头 → jwt（与运行时一致）
    assert_eq!(classify_path("/chat/health"), "jwt");
    // /access_log 不以 /access-log 开头（下划线不误伤连字符前缀）→ jwt
    assert_eq!(classify_path("/access_log"), "jwt");
    // /user-group 以 /user 开头 → admin（与运行时 role_auth 前缀判定一致）
    assert_eq!(classify_path("/user-group"), "admin");
    // /auth/logout 以 /auth/login 之外前缀命中 public 家族前缀
    assert_eq!(classify_path("/auth/register"), "public");
}

// ── annotate_auth ──

/// 构造最小 OpenApi：四类路径各一 + 1 个已带 security 的 /chat 存根
fn make_openapi() -> OpenApi {
    let mut openapi = OpenApiBuilder::new()
        .info(InfoBuilder::new().title("t").version("1.0.0").build())
        .paths(Paths::new())
        .build();

    let paths = [
        ("/auth/login", None),
        ("/tenant/1", None),
        ("/user/list", None),
        ("/message/create", None),
        (
            "/chat",
            Some(vec![SecurityRequirement::new(
                "bearer_jwt",
                std::iter::empty::<String>(),
            )]),
        ),
    ];
    for (path, security) in paths {
        let mut op = Operation::new();
        op.summary = Some(format!("summary_of_{path}"));
        op.description = Some("desc".to_string());
        op.security = security;
        openapi
            .paths
            .paths
            .insert(path.to_string(), PathItem::new(HttpMethod::Post, op));
    }
    openapi
}

/// 读取 operation 的 x-auth 扩展值
fn x_auth_of<'a>(openapi: &'a OpenApi, path: &str) -> Option<&'a str> {
    openapi
        .paths
        .paths
        .get(path)
        .and_then(|item| item.post.as_ref())
        .and_then(|op| op.extensions.as_ref())
        .and_then(|e| e.get("x-auth"))
        .and_then(|v| v.as_str())
}

#[test]
fn annotate_auth_全量标注() {
    let openapi = annotate_auth(make_openapi());
    // 每个 operation 都有 x-auth 扩展
    assert_eq!(x_auth_of(&openapi, "/auth/login"), Some("public"));
    assert_eq!(x_auth_of(&openapi, "/tenant/1"), Some("super_admin"));
    assert_eq!(x_auth_of(&openapi, "/user/list"), Some("admin"));
    assert_eq!(x_auth_of(&openapi, "/message/create"), Some("jwt"));
    assert_eq!(x_auth_of(&openapi, "/chat"), Some("jwt"));

    // 非 public operation 统一 security: [{bearer_jwt: []}]
    for path in ["/tenant/1", "/user/list", "/message/create", "/chat"] {
        let op = openapi.paths.paths.get(path).unwrap().post.as_ref().unwrap();
        let sec = op.security.as_ref().expect("非 public 应有 security");
        assert_eq!(sec.len(), 1);
        let value = serde_json::to_value(&sec[0]).expect("security 应可序列化");
        assert!(value.get("bearer_jwt").is_some(), "{path} 应有 bearer_jwt 要求");
    }
    // public operation 清空 security（避免「标注 public 又带 security」自相矛盾）
    let op = openapi
        .paths
        .paths
        .get("/auth/login")
        .unwrap()
        .post
        .as_ref()
        .unwrap();
    assert!(op.security.is_none(), "public 端点 security 应为 None");

    // components.securitySchemes 登记 bearer_jwt（type: http, scheme: bearer）
    let components = openapi.components.as_ref().expect("应有 components");
    assert!(
        components.security_schemes.contains_key("bearer_jwt"),
        "securitySchemes 应含 bearer_jwt"
    );
}

#[test]
fn annotate_auth_securitySchemes幂等() {
    let once = annotate_auth(make_openapi());
    let twice = annotate_auth(once);
    let schemes = twice.components.as_ref().unwrap().security_schemes.clone();
    assert_eq!(schemes.len(), 1, "调用两次仍只有一条 bearer_jwt");
    assert!(schemes.contains_key("bearer_jwt"));
}

#[test]
fn annotate_auth_既有内容不被破坏() {
    let before = make_openapi();
    let after = annotate_auth(before.clone());
    // 追加字段之外：paths 集合、summary / description / info 逐项不变
    assert_eq!(before.paths.paths.len(), after.paths.paths.len());
    assert_eq!(before.info.title, after.info.title);
    assert_eq!(before.info.version, after.info.version);
    for (path, item_before) in &before.paths.paths {
        let item_after = &after.paths.paths[path];
        assert_eq!(
            item_before.post.as_ref().and_then(|op| op.summary.clone()),
            item_after.post.as_ref().and_then(|op| op.summary.clone()),
            "{path} summary 不应被修改"
        );
        assert_eq!(
            item_before.post.as_ref().and_then(|op| op.description.clone()),
            item_after.post.as_ref().and_then(|op| op.description.clone()),
            "{path} description 不应被修改"
        );
    }
}
