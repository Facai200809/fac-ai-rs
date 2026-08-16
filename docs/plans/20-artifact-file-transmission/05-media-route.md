# 步骤 5：gateway media 路由（GET /media/{conversation_id}/{*path}）

> 文件：`src/gateway/mod.rs`（AppState）、`src/gateway/handler/business/media.rs`（新文件）、`src/gateway/handler/business/mod.rs`（登记）、`src/gateway/router.rs`（路由注册 + OpenAPI 存根）
> 依赖：[步骤 1](./01-shared-types.md)（路径工具已下沉 shared/schema/artifact.rs，方案 A 已确认）
> 决策依据：ADR-028 决策 1（Q1：gateway 静态 media 路由直读 workspace 文件，JWT + 会话归属 + 路径越界防护，复用工具层路径校验思路）、决策 2/Q3（相对路径形态，前端拼 media URL）、负面后果缓解（仅暴露白名单产物类型）

---

## 目标

为产物文件建立对外传输通道：`GET /media/{conversation_id}/{*path}` 直读对应 conversation 的 workspace 文件（ADR-028 Q1：一期最简、零新增基础设施）。鉴权 = JWT（全局中间件自动生效）+ 会话归属校验；安全 = 路径越界防护 + 产物类型白名单——两者**直接复用步骤 1 下沉到 shared/schema/artifact.rs 的路径工具**（方案 A 已确认，gateway → shared 依赖合法）。

---

## 模块结构

```
src/gateway/
├── mod.rs                              ← AppState 新增 workspace_root: String
├── handler/business/
│   ├── mod.rs                          ← pub mod media;
│   └── media.rs                        ← get_media handler（新文件）
└── router.rs                           ← 注册 GET /media/{conversation_id}/{*path} + OpenAPI 存根
```

---

## 核心定义

### 1. AppState 扩展（gateway/mod.rs）

```rust
pub struct AppState {
    // ... 既有字段不变
    /// workspace 根目录（来自配置 agent.workspace，media 路由按 conversation_id 派生隔离目录）
    pub workspace_root: String,
}

// run() 构造处：workspace_root: cfg.agent.workspace.clone(),
```

### 2. media handler（gateway/handler/business/media.rs）

```rust
/// GET /media/{conversation_id}/{*path}——产物文件下载（ADR-028 Q1）
///
/// 鉴权链路：
/// 1. jwt_auth 全局中间件（/media 不在 PUBLIC_PATHS 白名单）→ 注入 AuthUser，缺 token 401
/// 2. 会话归属校验：conversation 存在 + tenant_id 匹配 + （user_id 匹配，管理员豁免同 chat_run 语义）
/// 3. 路径校验：复用 shared/schema/artifact.rs 的 resolve_workspace_path（越界 → 404）
///    + is_allowed_artifact_extension（白名单外 → 404）——与 write_file 写入侧同一套判定
/// 4. tokio::fs::read 读取 → 按扩展名静态 MIME 表回包
pub async fn get_media(
    State(state): State<AppState>,
    auth: axum::Extension<AuthUser>,
    axum::extract::Path((conversation_id, path)): axum::extract::Path<(i64, String)>,
) -> Result<Response, ApiError> {
    // 1. 查 conversation（tenant_id + deleted_at IS NULL），不存在 → NotFound
    // 2. 归属校验：conv.user_id != auth.user_id → Unauthorized
    //    ⚠️ [待用户确认 Q1] 是否保留管理员豁免（role == SuperAdmin/TenantAdmin 放行）：
    //    review 发现 chat_run 实际无管理员豁免（chat.rs L48-50 纯 user_id 相等校验），
    //    ADR-028 决策 1 原文为「会话归属校验（同其它业务端点）」——原计划声称
    //    「管理员豁免对齐 chat_run 语义」与事实不符；是否豁免已提问用户，按答复定稿。
    // 3. conv_workspace = PathBuf::from(&state.workspace_root).join(format!("conv-{conversation_id}"))
    //    （对齐 session.rs derive_workspace 的隔离规则：{workspace_root}/conv-{id}/）
    // 4. full = crate::shared::schema::artifact::resolve_workspace_path(&conv_workspace, &path)
    //    None → NotFound("路径越界")（校验 workspace 内绝对路径 + 相对路径 `..` 越界）
    // 5. 白名单：crate::shared::schema::artifact::is_allowed_artifact_extension(&path)
    //    为 false → NotFound("产物类型不在白名单")
    // 6. tokio::fs::read(&full).await → Ok(bytes) / Err(NotFound) → NotFound("产物文件不存在")
    // 7. 响应：([(header::CONTENT_TYPE, mime_of(&path))], bytes)
    { ... }
}

/// 扩展名 → MIME 静态映射（仅白名单类型，无需 mime_guess 依赖）
fn mime_of(path: &str) -> &'static str {
    // md → "text/markdown; charset=utf-8"
    // json → "application/json; charset=utf-8"
    // html → "text/html; charset=utf-8"
    // ts/tsx → "text/plain; charset=utf-8"
    // svg → "image/svg+xml"
    // 默认 → "application/octet-stream"
    { ... }
}
```

### 3. 路由注册（gateway/router.rs）

```rust
// media 独立路由（文件下载，不经过 Endpoint 框架；`{*path}` 为 axum 0.8 通配段）
router = router.route(
    "/media/{conversation_id}/{*path}",
    axum::routing::get(media::get_media),
);

// OpenAPI 存根（对齐 /chat 模式：不参与实际路由，仅 spec 生成）
#[allow(dead_code)]
#[utoipa::path(
    get,
    path = "/media/{conversation_id}/{path}",
    tag = "media",
    operation_id = "media_get",
    description = "下载 conversation 的 workspace 产物文件（JWT 鉴权 + 会话归属校验 + 路径越界防护 + 类型白名单）。path 为 workspace 相对路径（如 data.json），与 artifact 事件/artifact_paths 存储一致。",
    params(
        ("conversation_id" = i64, Path, description = "会话 ID（雪花 ID 十进制）"),
        ("path" = String, Path, description = "workspace 相对路径（可含子目录）"),
    ),
    responses(
        (status = 200, description = "产物文件内容", content_type = "application/octet-stream"),
        (status = 401, description = "未登录或无权访问此 conversation"),
        (status = 404, description = "conversation 不存在 / 路径越界 / 类型不在白名单 / 文件不存在"),
    ),
    security(("bearer_jwt" = []))
)]
fn media_get_doc() {}
```

---

## 调用关系

```
前端（由 artifact 事件 / artifact_paths 拿到相对路径，自行拼 URL）
   │  GET /media/{conversation_id}/{rel_path}  （Authorization: Bearer <JWT>）
   ▼
jwt_auth（全局中间件，/media 非公开路径 → 验签注入 AuthUser）
   ▼
role_auth（/media 不在管理员/超管白名单 → 默认放行）
   ▼
get_media
   ├─ conversation 查询（tenant_id + 软删过滤）→ 404 / 401
   ├─ shared::schema::artifact::resolve_workspace_path(conv_workspace, path) → None → 404（越界防护）
   ├─ shared::schema::artifact::is_allowed_artifact_extension(path) → false → 404（白名单）
   ├─ tokio::fs::read(full) → 404 / 200 bytes
   └─ 响应：Content-Type（静态 MIME 表）+ 文件字节
```

依赖方向：`gateway → shared`（`use crate::shared::schema::artifact::...`），合法白名单内（ARCHITECTURE.md §3.1/§3.2，方案 A 已确认）。

---

## 设计要点

1. **一期最简：gateway 直读 workspace 文件系统**（ADR-028 Q1 已确认）：零新增依赖、零新增基础设施；对象存储 / 存储抽象留待二期（对比表 B/C 放弃）。隐含部署约束——gateway 与 worker 须共享 workspace 文件系统（同机或共享卷），ADR-028 负面后果已记录（无法共享则退化为对象存储方案，部署层处理非本计划范围）。

2. **URL 形态 `{conversation_id}/{*path}` 与相对路径存储对齐**：事件与 `artifact_paths` 存 workspace 相对路径（Q3），前端已知 threadId（= conversation_id），拼 `GET /media/{threadId}/{path}` 即可。conversation_id 必须显式在 URL 中——媒体目录按 conversation 隔离（`{workspace_root}/conv-{id}/`，session.rs `derive_workspace` 同款规则），归属校验也需要它。

3. **鉴权三层**：① JWT（全局中间件自动覆盖，/media 不进 `PUBLIC_PATHS`）；② 会话归属（tenant_id 匹配 + user_id 匹配；⚠️ 管理员豁免**待用户确认 Q1**——review 核验 `chat_run`（gateway/handler/business/chat.rs L48-50）为纯 `conv.user_id != auth.user_id → 401`，全 gateway 无会话归属管理员豁免先例，ADR-028 决策 1 原文「同其它业务端点」；若用户选择豁免，需在 spec/auth-contract 显式登记该差异，否则严格对齐 chat_run 纯 user_id 校验）；③ 文件本身无附加权限——只要会话归属通过即可读该会话全部产物（一期极简，粒度到会话级）。media 路由返回 401/404 不泄露路径存在性。

4. **越界防护与类型白名单直接复用 shared 路径工具（方案 A，用户已确认）**：ADR-028 Q1 原文「复用工具层路径校验思路」——`resolve_workspace_path` 覆盖「相对路径 `..` 越界（纯词法）+ workspace 内绝对路径放行 + 其余拒绝」；`is_allowed_artifact_extension` 覆盖产物类型白名单。两函数已在步骤 1 下沉到 `shared/schema/artifact.rs`（agent 工具与 gateway 共用一套），media handler 经 `gateway → shared` 合法依赖直接调用，**无重复实现、无两套规则漂移**——写入时校验过的路径，读取侧必然放行，两侧一致无「写得了读不了」或反向口子。用户选型理由（复用优先决策树第 3 分支）见步骤 1 设计要点 5。

5. **类型白名单 = 产物类型白名单**：仅暴露 `ALLOWED_ARTIFACT_EXTENSIONS`（md/json/html/ts/tsx/svg）——与 write_file 允许写入的类型是同一份集合（步骤 1 统一命名），杜绝「暴露 write_file 写不出的类型」。非白名单扩展名（如 `.env` / `.db` / 无扩展名）一律 404，即使文件在 workspace 内（ADR-028 负面后果缓解「仅暴露白名单产物类型」）。

6. **MIME 静态映射而非新增依赖**：白名单只有 5 类扩展名，静态表足够（`mime_guess` 等 crate 无需引入）；`ts`/`tsx` 按纯文本、`svg` 按 `image/svg+xml`（前端可直接 `<img src>` 渲染）。tower-http 0.7 的 `fs` feature 已无 `NamedFile` 的 axum IntoResponse 实现（0.6+ 改为 ServeFile/ServeDir service），直接 `tokio::fs::read` + 字节回包最简——产物文件通常小于 10MB（write_file 内容受工具参数约束），一期内存读取可接受；超大文件流式响应留待二期（可换 `ServeFile` service 或 `Body::from_stream`）。

7. **OpenAPI 文档**：media 是绕过 Endpoint 框架的裸路由，对齐 `/chat` 的模式（`#[utoipa::path]` 存根 + 手动 merge 进 `build_openapi`），保证在线 Swagger UI 与离线 gen-doc 输出一致；`*path` 通配段在文档中表示为 `{path}` 路径参数。
