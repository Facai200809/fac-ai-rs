# 步骤 7：get_endpoint 的鉴权要求（gateway spec 附加鉴权元数据）

> 文件（方案 A）：`src/gateway/router.rs`（build_openapi 后处理）、`src/mcp_server/spec/model.rs`（已含 x_auth 字段，本步接线）、`src/mcp_server/spec/index.rs`（to_detail 填充 auth）、`src/gateway/middleware/jwt.rs` / `auth.rs`（仅读取常量）
> 文件（方案 B）：`src/mcp_server/spec/loader.rs`（内置静态映射表）
> 依赖：[步骤 2](./02-spec-model.md)（模型含 `x_auth` / `security` 字段）、[步骤 5](./05-mcp-handler-tools.md)（get_endpoint 输出）
> ⚠️ **方案待用户确认**（README「待用户决策」；本步按推荐方案 A 编写主路径）

---

## 目标

让 `get_endpoint` 的 `auth` 字段返回准确的鉴权要求（`public` / `jwt` / `admin` / `super_admin`）。当前 openapi.yaml 中 namespace 框架生成的端点**没有任何鉴权信息**（仅 /chat、/media 存根带 `security`），且 gateway 的鉴权规则（JWT 白名单 `PUBLIC_PATHS`、角色路径 `SUPER_ADMIN_PATHS` / `ADMIN_PATHS`）是中间件静态常量——需确定鉴权信息的来源通道，保证「一次编写、随 spec 自动更新」。

---

## 模块结构

```
src/gateway/
└── router.rs                    ← 方案 A：build_openapi 末尾调用 annotate_auth（或独立 gateway/spec_auth.rs）
src/mcp_server/spec/
├── model.rs                     ← Operation.x_auth / security 字段（步骤 2 已定义，本步接线读取）
├── loader.rs                    ← 方案 B：解析后按静态映射表打标（备选路径）
└── index.rs                     ← to_detail 填充 EndpointDetail.auth
```

---

## 背景：现状盘点（步骤 7 的提出依据）

| 端点来源 | 鉴权信息现状 |
|---------|-------------|
| namespace 框架（message/conversation/tenant/user/group/log/memory/skill/mcp/auth 等） | **无**任何 security / 鉴权标注（`namespace.rs::EndpointDoc` 不生成 security） |
| /chat、/chat/stream、/chat/stop、/media 存根 | 有 `security(("bearer_jwt" = []))`，但 spec 中**无 securitySchemes 定义**，信息不完整 |
| 运行时真实规则 | `jwt.rs::PUBLIC_PATHS`（/auth/login、/auth/register、/health、/swagger-ui、/api-docs 放行）+ `auth.rs` 角色路径（/tenant → super_admin；/user、/group、/access-log、/agent-log → admin） |

---

## 方案 A（推荐）：gateway 在 spec 中附加鉴权元数据，MCP 纯读 spec

### 核心定义（gateway 侧：build_openapi 后处理）

```rust
// src/gateway/router.rs（或新增 gateway/spec_auth.rs，按实现规模定）

/// 依据中间件白名单常量为 spec 的每个 operation 附加鉴权元数据。
///
/// - 路径命中 PUBLIC_PATHS → x-auth: public
/// - 路径命中 SUPER_ADMIN_PATHS → x-auth: super_admin
/// - 路径命中 ADMIN_PATHS → x-auth: admin
/// - 其余 → x-auth: jwt（需登录即可访问）
///
/// 同时：
/// - 为 components 补充 securitySchemes.bearer_jwt（type: http, scheme: bearer）
/// - 非 public operation 补充 security: [{bearer_jwt: []}]（对齐 /chat 存根既有标注）
///
/// 规则常量与中间件共用同一来源（use crate::gateway::middleware::*），
/// 鉴权规则变更 → 重新 gen-doc → MCP 重启即反映，MCP 代码零改动。
pub fn annotate_auth(mut openapi: utoipa::openapi::OpenApi) -> utoipa::openapi::OpenApi {
    // 遍历 openapi.paths：对每个 method 的 operation：
    //   let auth = match path 前缀匹配 { public => "public", super_admin => "super_admin",
    //                                     admin => "admin", _ => "jwt" };
    //   operation 扩展字段写入 x-auth: auth（serde 原生支持扩展名键）
    //   auth != public 时写入 security: [{bearer_jwt: []}]
    // components.securitySchemes 补充 bearer_jwt（幂等）
    { ... }
}

// build_openapi 末尾改为：
pub fn build_openapi(namespaces: &[Namespace<AppState>]) -> utoipa::openapi::OpenApi {
    let mut openapi = /* 既有合并逻辑 */;
    annotate_auth(openapi)
}
```

> utoipa `Operation` 支持扩展字段（`x-*`）——`OperationBuilder` 的 `extensions`（或直接操作 `Operation.extensions`），`x-auth` 与 `security` 均随 `to_yaml()` 落入 openapi.yaml，Swagger UI 亦可见，不影响既有消费者。

### mcp_server 侧：读取并输出

```rust
// spec/model.rs（步骤 2 已定义字段，本步接线）
pub struct Operation {
    // ...
    /// 鉴权要求（读 spec 中 x-auth 扩展；缺省按 security 兜底推导）
    pub x_auth: Option<String>,
    pub security: Option<Vec<HashMap<String, Vec<serde_json::Value>>>>,
}

// spec/loader.rs：from_value 抽取 operation 时读取 x-auth / security
// spec/index.rs::to_detail：auth = operation.x_auth.clone()
//     .or_else(|| 由 security 推导：security 非空 → "jwt"，空/缺省 → "public")
//     .unwrap_or("public")（缺省值按 ADR-029 安全基线：无标注默认需登录？→ 见设计要点 3）
```

---

## 方案 B（备选）：MCP 内置静态鉴权映射表

```rust
// src/mcp_server/spec/loader.rs：解析后按路径前缀打标（与 gateway 中间件规则平行维护）

/// 与 gateway/middleware 白名单平行的静态映射（方案 B：改动此表需同步改 gateway）
fn auth_for_path(path: &str) -> &'static str {
    // 前缀匹配：/auth/login、/auth/register、/health、/swagger-ui、/api-docs → "public"
    // /tenant → "super_admin"
    // /user、/group、/access-log、/agent-log → "admin"
    // 其余 → "jwt"
    { ... }
}
```

---

## 调用关系（方案 A）

```
fac gen-doc
  └─ gateway::router::build_openapi(namespaces)
       └─ annotate_auth(openapi)                 ← 按中间件白名单常量打标（本步新增）
            └─ openapi.yaml（含 x-auth / security / securitySchemes）
                 ↓（落盘）
cargo run -- doc-mcp-server
  └─ spec::loader 解析 → Operation.x_auth / security
       └─ get_endpoint → EndpointDetail.auth     ← 直接读 x-auth（MCP 侧零规则逻辑）
```

---

## 设计要点

1. **为什么推荐方案 A**：核心诉求是「一次编写、后续无需改动」。鉴权规则属于契约的一部分，方案 B 把规则复制到 MCP 侧等于制造第二份真相源——中间件白名单一改，MCP 必须同步改代码重部署，与 ADR-029 决策 1 的「gen-doc → 重启」工作流冲突。方案 A 把鉴权信息并入 spec（单一真相源），规则变更后重新 gen-doc + 重启即自动反映；gateway 侧改动是一次性的（`annotate_auth` 纯函数），且与「MCP 与 gateway 运行时解耦」不冲突——MCP 依旧只读文件。

2. **规则常量单一来源**：`annotate_auth` 直接 `use` 中间件的 `PUBLIC_PATHS` / `SUPER_ADMIN_PATHS` / `ADMIN_PATHS`（同一 gateway 层内引用，不违反依赖红线），杜绝「spec 标注规则」与「运行时规则」分叉；前缀匹配逻辑与中间件逐字一致（`starts_with`）。

3. **缺省语义按安全基线取值**：`x-auth` 缺省时（如未来新增未知端点）按「无标注 → 保守默认」推导：security 非空 → jwt；完全无标注 → 按 public 展示但附 `note: "未标注"` 提示——文档服务只做**契约展示**，不替代运行时鉴权，提示语引导前端「以实际响应为准」。

4. **扩展字段 `x-auth` 比只靠 `security` 更完整**：`security` 只能表达「需要 bearer 认证」，表达不了角色要求（admin / super_admin）；`x-auth` 自定义扩展承载完整四级语义（public / jwt / admin / super_admin），`security` 同步补齐让 Swagger UI 也能显示锁标，两者互为补充。

5. **对既有 spec 消费者的影响面**：`annotate_auth` 只做**追加**（加扩展字段 / security / securitySchemes），不改动既有 path / schema / 描述；gen-doc 输出仍与 Swagger UI 一致（同一 `build_openapi`），无第二份文档漂移。

6. **方案 B 的适用场景**：若用户明确「gateway 一行代码都不许动」，则退化为 B——此时须在计划中登记「鉴权规则变更需同步改 MCP 并重部署」的维护债，并在 `get_server_info` 输出中标注鉴权规则版本 / 更新日期，降低静默漂移风险。
