# 步骤 7：get_endpoint 的鉴权要求（gateway gen-doc 附加鉴权元数据）

> 文件：`src/gateway/spec_auth.rs`（新增）、`src/gateway/mod.rs`（登记子模块）、`src/gateway/router.rs`（build_openapi 末尾调用）、`src/gateway/middleware/jwt.rs` / `auth.rs`（白名单常量改 `pub(crate)`）、`src/test/unit/spec_auth.rs`（新增单测）
> 依赖：无 mcp_server 侧依赖（纯 gateway 改动，可与步骤 3~6 完全并行）；MCP 侧读取由步骤 2（loader 抽取 `x-auth` / `security`）与步骤 3（`to_detail` 输出 `auth`）预留，端到端验证在步骤 8
> ✅ **用户已确认方案 A**（见 README「已确认决策」）：gateway gen-doc 在 spec 中按中间件白名单常量给每个接口附加鉴权元数据（`x-auth: public|jwt|admin|super_admin` + `security`/`securitySchemes`），MCP 纯读 spec——鉴权规则变更只需重新 gen-doc + 重启，MCP 零改动

---

## 目标

让 `get_endpoint` / `list_endpoints` 返回的 `auth` 字段准确反映每个端点的鉴权要求（`public` / `jwt` / `admin` / `super_admin`）。现状：namespace 框架生成的端点（message/conversation/tenant/user/group/log/memory/skill/mcp/auth 等）在 openapi.yaml 中**无任何鉴权信息**（仅 /chat、/media 存根带 `security(("bearer_jwt" = []))`，且 spec 中无 securitySchemes 定义）；运行时真实规则是中间件静态常量（`jwt.rs::PUBLIC_PATHS`、`auth.rs::SUPER_ADMIN_PATHS` / `ADMIN_PATHS`）。本步在 gateway 侧一次性把鉴权规则并入 spec 生成链路，使 openapi.yaml 成为自包含的鉴权契约源。

---

## 模块结构

```
src/gateway/
├── mod.rs                     ← +pub mod spec_auth;
├── spec_auth.rs               ← 新增：annotate_auth 纯函数（build_openapi 后处理）
├── router.rs                  ← build_openapi 末尾调用 spec_auth::annotate_auth
└── middleware/
    ├── jwt.rs                 ← PUBLIC_PATHS 改 pub(crate)（行为不变，仅可见性）
    └── auth.rs                ← SUPER_ADMIN_PATHS / ADMIN_PATHS 改 pub(crate)（行为不变）
src/test/unit/
└── spec_auth.rs               ← annotate_auth / classify_path 单测
```

> MCP 侧无新增文件：`spec/model.rs` 的 `Operation.x_auth` / `security` 字段、`spec/loader.rs` 的抽取、`spec/index.rs::to_detail` 的 `auth` 推导均在步骤 2/3 完成，本步只做端到端接线验证。

---

## 核心定义

### gateway 侧：`src/gateway/spec_auth.rs`（新增）

```rust
//! OpenAPI spec 鉴权元数据附加（ADR-029 决策 3 的鉴权要求，用户已确认方案 A）。
//!
//! gen-doc 时按中间件白名单常量为每个 operation 附加 x-auth 扩展与 security，
//! 使 openapi.yaml 自带完整鉴权契约；MCP 侧纯读 spec 即可返回鉴权要求，
//! 鉴权规则变更 = 重新 gen-doc + 重启，MCP 代码零改动。

use utoipa::openapi::extensions::Extensions;
use utoipa::openapi::path::PathItem;
use utoipa::openapi::security::{
    HttpAuthScheme, HttpBuilder, SecurityRequirement, SecurityScheme,
};
use utoipa::openapi::{Components, OpenApi};

use crate::gateway::middleware::auth::{ADMIN_PATHS, SUPER_ADMIN_PATHS};
use crate::gateway::middleware::jwt::PUBLIC_PATHS;

/// 依据中间件白名单常量为 spec 的每个 operation 附加鉴权元数据（纯追加，不改既有内容）。
///
/// 规则（与中间件运行时逐字一致的前缀匹配）：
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
    // 1. 遍历 openapi.paths.paths（HashMap<String, PathItem>，iter_mut）：
    //      for (path, item) in paths.iter_mut() {
    //          let auth = classify_path(path);
    //          for op in [&mut item.get, &mut item.put, &mut item.post, &mut item.delete,
    //                     &mut item.options, &mut item.head, &mut item.patch, &mut item.trace]
    //              .into_iter().flatten() {
    //              op.extensions.get_or_insert_with(Extensions::default)
    //                  .insert("x-auth", serde_json::json!(auth));
    //              if auth == "public" {
    //                  op.security = None;
    //              } else {
    //                  op.security = Some(vec![SecurityRequirement::new("bearer_jwt",
    //                      std::iter::empty::<String>())]);
    //              }
    //          }
    //      }
    // 2. openapi.components.get_or_insert_with(Components::default)
    //      .security_schemes 插入 "bearer_jwt" →
    //      SecurityScheme::Http(HttpBuilder::new()
    //          .scheme(HttpAuthScheme::Bearer).bearer_format("JWT").build())   // 幂等：contains_key 则跳过
    //
    //    注意（review 修正）：utoipa 5.5.0 的 Components.security_schemes 类型为
    //    BTreeMap<String, SecurityScheme>（非 RefOr<SecurityScheme>），直接插入
    //    SecurityScheme 值即可，无需 RefOr::T 包装（RefOr 仅用于 schemas / responses）。
    { ... }
}

/// 路径 → 鉴权级别（前缀匹配，与中间件逐字一致）。
///
/// 顺序：PUBLIC_PATHS → SUPER_ADMIN_PATHS → ADMIN_PATHS → 默认 "jwt"。
/// 前缀互不重叠，顺序不影响结果；public-first 表达「无需登录」优先语义。
fn classify_path(path: &str) -> &'static str { { ... } }
```

### gateway 侧：中间件常量可见性（行为零变化）

```rust
// src/gateway/middleware/jwt.rs
/// 公开路径白名单（无需 JWT 即可访问）。
/// `pub(crate)`：供 spec_auth::annotate_auth 读取（仅可见性变更，运行时行为不变）。
pub(crate) const PUBLIC_PATHS: &[&str] = &[
    "/auth/login",
    "/auth/register",
    "/health",
    "/swagger-ui",
    "/api-docs",
];

// src/gateway/middleware/auth.rs
pub(crate) const SUPER_ADMIN_PATHS: &[&str] = &["/tenant"];
pub(crate) const ADMIN_PATHS: &[&str] = &[
    "/user",
    "/group",
    "/access-log",
    "/agent-log",
];
```

### gateway 侧：build_openapi 接线（src/gateway/router.rs）

```rust
pub fn build_openapi(namespaces: &[Namespace<AppState>]) -> utoipa::openapi::OpenApi {
    let mut openapi = /* 既有合并逻辑（namespace + chat_openapi + media_openapi）*/;
    // 附加鉴权元数据（本步新增，纯追加；Swagger UI 与既有消费者不受影响）
    crate::gateway::spec_auth::annotate_auth(openapi)
}
```

### mcp_server 侧（步骤 2/3 已定义，本步仅确认接线）

```rust
// spec/model.rs（步骤 2 已定义）
pub struct Operation {
    // ...
    /// 鉴权要求（读 spec 中 x-auth 扩展；public|jwt|admin|super_admin）
    pub x_auth: Option<String>,
    /// security 要求（如 [{bearer_jwt: []}]）
    pub security: Option<Vec<HashMap<String, Vec<serde_json::Value>>>>,
}

// spec/loader.rs（步骤 2）：from_value 抽取 operation 时读取 "x-auth" 与 "security" 键

// spec/index.rs::to_detail（步骤 3）：auth 推导规则（本步不改代码，语义如下）
//   op.x_auth.clone()
//     .or_else(|| (op.security.as_ref().is_some_and(|s| !s.is_empty())).then(|| "jwt".to_string()))
//     // 完全无标注（旧 spec 未重新 gen-doc）→ None；
//     // 工具输出层附 note「该端点 spec 未标注鉴权，请确认 openapi.yaml 已由最新 gateway 生成」
```

### 单测（src/test/unit/spec_auth.rs，新增）

| 用例 | 断言 |
|------|------|
| `classify_path 四分支` | `/auth/login`→public、`/tenant`→super_admin、`/user/{id}`→admin、`/message/create`→jwt |
| `classify_path 前缀边界` | `/chat/health` → jwt（不以 `/health` 开头，与运行时一致）；`/access_log` → jwt（不以 `/access-log` 开头，下划线不误伤连字符前缀）；`/user-group` → admin（`"/user-group".starts_with("/user")` 为 true，与运行时 `role_auth` 前缀判定一致） |
| `annotate_auth 全量标注` | 构造最小 OpenApi（四类路径各一 + 1 个已带 `security` 的 /chat 存根）→ 断言每个 operation 的 `x-auth` 扩展、非 public 的 `security`、public 的 `security=None` |
| `securitySchemes 幂等` | 调用两次 annotate_auth → securitySchemes 仍只有一条 bearer_jwt |
| `既有内容不被破坏` | 标注前后 paths / schemas / info 除追加字段外逐字节一致（对既有消费者纯追加的回归保护） |

---

## 调用关系

```
fac gen-doc / Swagger UI / api-docs
  └─ gateway::router::build_openapi(namespaces)
       ├─ namespace / chat / media 合并（既有逻辑，不动）
       └─ spec_auth::annotate_auth(openapi)              ← 本步新增（纯追加）
            ├─ 遍历 paths → 每个 Operation：写 x-auth 扩展 + security
            └─ components.securitySchemes += bearer_jwt
                 ↓ to_yaml() / to_json()
              openapi.yaml / /api-docs/openapi.json（含 x-auth / security / securitySchemes）
                 ↓（gen-doc 落盘）
              doc-mcp-server（步骤 2 loader 抽取 x-auth/security）
                 └─ get_endpoint / list_endpoints → auth（步骤 3 to_detail 推导输出）
```

---

## 设计要点

1. **用户决策（方案 A）与理由**：用户已确认「鉴权要求数据来源 = gateway gen-doc 在 spec 中按中间件白名单常量附加鉴权元数据，MCP 纯读 spec」。鉴权规则属于契约的一部分，备选方案 B（MCP 内置静态鉴权映射表）等于在 MCP 侧复制一份规则、制造第二真相源——中间件白名单一改，MCP 必须同步改代码重部署，与 ADR-029 决策 1「gen-doc → 重启」工作流冲突；方案 A 使规则变更 = 重新 gen-doc + 重启即自动反映，MCP 代码零改动，正是「一次编写」诉求的落点。gateway 侧改动是一次性纯函数（`annotate_auth`），且不破坏「MCP 与 gateway 运行时解耦」——MCP 依旧只读文件。

2. **规则常量单一来源（杜绝分叉）**：`annotate_auth` 直接 `use` 中间件的 `PUBLIC_PATHS` / `SUPER_ADMIN_PATHS` / `ADMIN_PATHS`（同一 gateway crate 层内引用，不违反依赖红线），故三处常量需从私有 `const` 改为 `pub(crate)`——这是唯一允许的行为外变更（可见性），运行时判定逻辑一字不动。前缀匹配（`starts_with`）与中间件逐字一致，spec 标注规则与运行时规则永远同源。

3. **为什么用 `x-auth` 扩展而非只靠 `security`**：`security` 只能表达「需要 bearer 认证」，表达不了角色要求（admin / super_admin）；`x-auth` 是 OpenAPI 规范扩展字段，承载完整四级语义（public / jwt / admin / super_admin）。`security` 与 `securitySchemes` 同步补齐，让 Swagger UI 也能显示锁标——两者互为补充，且对既有消费者（前端类型生成、Swagger UI）纯追加、零破坏。

4. **分类顺序与运行时一致（含微妙边界）**：先 PUBLIC_PATHS、再 SUPER_ADMIN_PATHS、再 ADMIN_PATHS、默认 jwt。前缀互不重叠，顺序不改变结果；public-first 表达「无需登录」优先语义。边界用例已验证：`/chat/health` 不以 `/health` 开头（前缀匹配不会误判为 public），运行时同样要求 JWT——`annotate_auth` 打标结果与中间件真实行为逐端点一致，这是「文档即契约」可信度的基础。

5. **public 清空 security、非 public 统一 bearer_jwt**：避免「标注 public 又带 security」的自相矛盾输出；当前全库唯一 security scheme 是 `bearer_jwt`（/chat、/media 存根即此），统一设置确定性强。维护提示：未来若引入其他 security scheme（如 OAuth2），需在本函数补充按 scheme 名区分写入的规则（记入设计债，当前不扩展）。

6. **MCP 侧兜底语义（旧 spec 场景）**：正常 gen-doc 后所有端点均有 `x-auth`，MCP 直接读取；若 spec 过期（未重新 gen-doc），`x_auth` 缺失时按保守语义推导：`security` 非空 → 推导 `jwt`（至少需要登录）；完全无标注 → `auth=None`，工具输出附 note 提示「spec 未标注鉴权，请确认 openapi.yaml 已由最新 gateway 生成」——文档服务只做契约展示、不臆造 `public` 误导前端（可选增强：`get_server_info` 增加 x-auth 覆盖统计，辅助发现过期 spec，见步骤 5）。

7. **为何本步独立于 mcp_server 步骤**：`annotate_auth` 是 gateway 侧纯函数改动，与 mcp_server 的查询 / 展开逻辑零耦合；MCP 侧的字段、抽取、推导已在步骤 2/3 预留完成。故本步可与步骤 3~6 完全并行开发，最后在步骤 8 以「gen-doc → 启动 → get_endpoint.auth」端到端验证闭环。
