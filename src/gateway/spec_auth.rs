//! OpenAPI spec 鉴权元数据附加（ADR-029 决策 3 的鉴权要求，用户已确认方案 A）。
//!
//! gen-doc 时按中间件白名单常量为每个 operation 附加 x-auth 扩展与 security，
//! 使 openapi.yaml 自带完整鉴权契约；MCP 侧纯读 spec 即可返回鉴权要求，
//! 鉴权规则变更 = 修改中间件白名单常量 → 重新 gen-doc → 重启 doc-mcp-server，
//! MCP 代码零改动（一次编写）。
//!
//! 本函数对 spec 只做**追加**（x-auth / security / securitySchemes），不改动既有
//! path / schema / 描述，Swagger UI 与既有消费者零影响。

use utoipa::openapi::extensions::Extensions;
use utoipa::openapi::security::{
    HttpAuthScheme, HttpBuilder, SecurityRequirement, SecurityScheme,
};
use utoipa::openapi::{Components, OpenApi};

use crate::gateway::middleware::auth::{ADMIN_PATHS, SUPER_ADMIN_PATHS};
use crate::gateway::middleware::jwt::PUBLIC_PATHS;

/// 依据中间件白名单常量为 spec 的每个 operation 附加鉴权元数据（纯追加，不改既有内容）。
///
/// 规则（与中间件运行时逐字一致的前缀匹配，见 [`classify_path`]）：
/// - 路径命中 `PUBLIC_PATHS` → `x-auth: "public"`
/// - 路径命中 `SUPER_ADMIN_PATHS` → `x-auth: "super_admin"`
/// - 路径命中 `ADMIN_PATHS` → `x-auth: "admin"`
/// - 其余 → `x-auth: "jwt"`（需登录即可访问）
///
/// 同时：
/// - `components.securitySchemes` 幂等补充 `bearer_jwt`（type: http, scheme: bearer, bearerFormat: JWT）
/// - 非 public operation 统一 `security: [{bearer_jwt: []}]`（对齐 /chat 存根既有标注）；
///   public operation 清空 security（避免「标注 public 又带 security」的自相矛盾）
pub fn annotate_auth(mut openapi: OpenApi) -> OpenApi {
    // 1. 遍历 paths 的每个 operation，写 x-auth 扩展 + security
    for (path, item) in openapi.paths.paths.iter_mut() {
        let auth = classify_path(path);
        for op in [
            &mut item.get,
            &mut item.put,
            &mut item.post,
            &mut item.delete,
            &mut item.options,
            &mut item.head,
            &mut item.patch,
            &mut item.trace,
        ]
        .into_iter()
        .flatten()
        {
            op.extensions
                .get_or_insert_with(Extensions::default)
                .insert("x-auth".to_string(), serde_json::json!(auth));
            if auth == "public" {
                op.security = None;
            } else {
                op.security = Some(vec![SecurityRequirement::new(
                    "bearer_jwt",
                    std::iter::empty::<String>(),
                )]);
            }
        }
    }

    // 2. components.securitySchemes 幂等登记 bearer_jwt
    //    （utoipa 5.5.0 的 security_schemes 为 BTreeMap<String, SecurityScheme>，直接插入）
    let components = openapi.components.get_or_insert_with(Components::default);
    if !components.security_schemes.contains_key("bearer_jwt") {
        components.security_schemes.insert(
            "bearer_jwt".to_string(),
            SecurityScheme::Http(
                HttpBuilder::new()
                    .scheme(HttpAuthScheme::Bearer)
                    .bearer_format("JWT")
                    .build(),
            ),
        );
    }

    openapi
}

/// 路径 → 鉴权级别（前缀匹配，与中间件逐字一致）。
///
/// 顺序：PUBLIC_PATHS → SUPER_ADMIN_PATHS → ADMIN_PATHS → 默认 "jwt"。
/// 前缀互不重叠，顺序不影响结果；public-first 表达「无需登录」优先语义。
/// `pub(crate)`：供 src/test/unit/spec_auth.rs 直接单测分类逻辑。
pub(crate) fn classify_path(path: &str) -> &'static str {
    if PUBLIC_PATHS.iter().any(|p| path.starts_with(p)) {
        "public"
    } else if SUPER_ADMIN_PATHS.iter().any(|p| path.starts_with(p)) {
        "super_admin"
    } else if ADMIN_PATHS.iter().any(|p| path.starts_with(p)) {
        "admin"
    } else {
        "jwt"
    }
}
