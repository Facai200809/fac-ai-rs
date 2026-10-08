# 步骤 03：装配参数化与路由拆分

> 文件：`src/gateway/router.rs`、`src/gateway/handler/namespace.rs`、`src/gateway/handler/endpoint.rs`
> 依赖：无（阶段 2 基础设施，可与 01 / 02 / 04 并行）

---

## 目标

把 `build_router` 从**无条件全量装配**改造为**参数化装配**：可指定挂载的 Namespace 子集、各独立路由组的开关、全局中间件开关、Swagger 开关（ADR-057 决策 6 明确要求的实现前提）；并把 `/upload/{conversation_id}` 从共享 multipart 路由中拆出，使其能单独挂载。

---

## 模块结构

```
src/gateway/
├── router.rs                    ← RouterAssembly + build_router_with + multipart 拆分
└── handler/
    ├── namespace.rs             ← Namespace::only()（端点子集过滤）
    └── endpoint.rs              ← EndpointRegister / EndpointDoc 暴露 route_path / route_method

src/test/unit/
├── router_assembly.rs           ← 新增：装配参数化的路由存在性/缺失性断言
├── namespace.rs                 ← 既有：补 only() 用例
└── mod.rs                       ← 登记
```

---

## 核心定义

### 1. `EndpointRegister` / `EndpointDoc` 暴露路由元数据（`endpoint.rs` / `namespace.rs`）

过滤器需要「按 (method, path) 挑端点」，而当前 registrar 是**无元数据的闭包**、`doc_entries` 是 `Box<dyn EndpointDoc>`。给两个 trait 各加两个只读方法：

```rust
// endpoint.rs
pub trait EndpointRegister<S: AppStateTrait> {
    fn register(&self, router: Router<S>) -> Router<S>;
    /// 该端点相对 Namespace 前缀的路径（如 "/create"、" /{id}"）
    fn route_path(&self) -> &'static str;
    /// HTTP 方法（如 "POST" / "GET"），用于同一路径下区分方法与端点
    fn route_method(&self) -> &'static str;
}
// 四个现有 impl 均直接返回 self.path / self.method（Endpoint 的这两个字段已是 pub）

// namespace.rs
pub trait EndpointDoc: Send + Sync {
    fn to_doc(&self, tag: &str, path_prefix: &str) -> DocEntry;
    fn route_path(&self) -> &'static str;
    fn route_method(&self) -> &'static str;
}
```

### 2. `Namespace::only()`（`namespace.rs`）

`Namespace.registrars` 由 `Vec<Box<dyn Fn(Router<S>) -> Router<S>>>` 改为携带元数据的结构：

```rust
struct Registrar<S: AppStateTrait> {
    path: &'static str,
    method: &'static str,
    f: Box<dyn Fn(Router<S>) -> Router<S> + Send + Sync>,
}

pub struct Namespace<S: AppStateTrait> {
    pub name: &'static str,
    pub description: &'static str,
    pub path_prefix: &'static str,
    registrars: Vec<Registrar<S>>,
    doc_entries: Vec<Box<dyn EndpointDoc>>,
}

impl<S: AppStateTrait> Namespace<S> {
    /// 仅保留指定的 (method, path) 端点（路由与 OpenAPI 条目同步过滤）。
    ///
    /// 用途：开放子集（ADR-057 决策 4）需要从某个既有 Namespace 中只取若干端点
    /// ——例如 `/conversation` 只开放 create / list / detail，不开放 update / delete。
    ///
    /// 语义：
    /// - 过滤是**白名单**式的：未列出的端点在本 Namespace 实例中**不存在**（既无路由也无文档）
    /// - 未匹配任何端点时不报错（调用方可能在多平台复用同一 route 清单）——
    ///   由 [`Self::route_paths`] 供测试断言「实际挂载了哪些」
    /// - 消费 `self` 返回 `Self`，保持 builder 链式风格
    pub fn only(self, routes: &[(&'static str, &'static str)]) -> Self { ... }

    /// 当前实例实际持有的 (method, path) 列表（升序稳定），供测试与 OpenAPI 生成核对。
    pub fn route_paths(&self) -> Vec<(&'static str, &'static str)> { ... }
}
```

### 3. `RouterAssembly`（`router.rs`）

```rust
/// 路由装配配置（ADR-057 决策 6：把装配参数化，而非新增一个函数照抄一遍）。
#[derive(Clone, Debug)]
pub struct RouterAssembly {
    /// 挂载的 Namespace 子集；`None` = 全部（`namespaces()` 的结果，并经 `namespace_filter` 过滤）
    pub namespaces: Option<Vec<Namespace<AppState>>>,
    /// 每个 Namespace 的端点白名单：(namespace 路径前缀, [(method, path)])；
    /// 未列出的 Namespace 全部端点都挂载
    pub endpoint_whitelist: Vec<(&'static str, Vec<(&'static str, &'static str)>)>,
    /// 是否挂 `/chat` `/chat/stop` `/chat/stream` `/chat/health`
    pub chat: bool,
    /// 是否挂 `/skill/upload` `/skill/preview`（skill multipart 组）
    pub skill_multipart: bool,
    /// 是否挂 `/upload/{conversation_id}`（用户文件上传）
    pub user_upload: bool,
    /// 是否挂 `/agent/{id}/skills` `/agent/{id}/mcps`
    pub agent_extras: bool,
    /// 是否挂 `/media/{conversation_id}/{*path}`
    pub media: bool,
    /// 是否挂 `/models`
    pub models: bool,
    /// 是否挂 Swagger UI + `/api-docs/openapi.json`
    pub swagger: bool,
    /// 是否挂全局中间件（`jwt_auth` + `role_auth`）
    pub global_auth_layer: bool,
}

impl RouterAssembly {
    /// 全量装配（与改造前的 `build_router` 行为逐字一致）
    pub fn full() -> Self { ... }

    /// 开放子集装配（ADR-057 决策 4 的清单，唯一事实源）
    pub fn open_subset() -> Self { ... }
}
```

`open_subset()` 的具体取值：

| 字段 | 值 | 对应 ADR-057 决策 |
|---|---|---|
| `namespaces` | `Some(vec![conversation::group()])` | 决策 4：仅会话管理的一部分 |
| `endpoint_whitelist` | `[("/conversation", [("POST","/create"), ("GET","/list"), ("GET","/{id}")])]` —— 由步骤 07 的 `OPEN_ENDPOINTS` 常量派生（剥掉 `/conversation` 前缀），**不在此处另写一份清单** | 决策 4：`Update` / `Delete` 不开放（决策 10） |
| `chat` | `true`（但**不含** `/chat/health`，见设计要点 3） | 决策 4：对话主链路 |
| `skill_multipart` | `false` | 决策 4：技能上传不开放 |
| `user_upload` | `true` | 决策 4：`POST /upload/{conversation_id}` |
| `agent_extras` | `false` | 决策 4 / 17：agent 列举不开放 |
| `media` | `true` | 决策 4：产物下载 |
| `models` | `false` | — |
| `swagger` | `false` | 决策 3：最小暴露（见设计要点 4） |
| `global_auth_layer` | `false` | 决策 3 / 6：开放面用独立中间件 |

### 4. 函数签名（`router.rs`）

```rust
/// 构建 gateway 全量 Router（内部通道，行为与改造前一致）。
pub fn build_router(state: AppState) -> Router {
    build_router_with(state, RouterAssembly::full())
}

/// 按装配配置构建 Router（开放子集与内部面共用同一实现）。
pub fn build_router_with(state: AppState, assembly: RouterAssembly) -> Router { ... }

/// `namespaces()` 不变（全量清单），新增按 assembly 过滤：
fn select_namespaces(assembly: &RouterAssembly) -> Vec<Namespace<AppState>> { ... }

/// OpenAPI 同步参数化：`build_openapi(namespaces)`（全量）与 `build_openapi_open()`（开放子集）。
pub fn build_openapi(namespaces: &[Namespace<AppState>]) -> utoipa::openapi::OpenApi { /* 不变 */ }

/// 开放子集：先取全量 spec，再按 `OPEN_ENDPOINTS`（归一化 + `/open/v1` 前缀）**按 operation 粒度**过滤。
pub fn build_openapi_open() -> utoipa::openapi::OpenApi { ... }
```

> **实现偏差（2026-10-08 订正）**：本节原设计为 `build_openapi_for(&assembly)`——复用装配配置做子集过滤。
> 实际实现走**无参** `build_openapi_open()`：取全量 spec 后按 `OPEN_ENDPOINTS` 常量过滤 paths（按 operation
> 粒度，因为同一路径可能挂未开放的 operation），并把鉴权元数据改写为 `x-auth: tenant_key`。
> 差异理由：子集口径的真正事实源是 `OPEN_ENDPOINTS`（步骤 07），而**不是** `RouterAssembly`——同一份
> 装配配置要同时喂路由与文档，一旦两者口径分叉（例如 `assembly.chat` 为真却漏了 `OPEN_ENDPOINTS` 里的 chat 项），
> 就会出现「文档有、路由无」或反之。让文档侧直接读路由侧那份常量，口径不可能分叉。
> 早期版本曾留下一份无人调用的 `build_openapi_for` 死代码，审阅阶段（2026-09-29）已删除。
> 偏差登记见 [README 实现偏差表](README.md#实现偏差与本文档伪代码不一致已确认) #2。

`build_router_with` 内部结构（顺序与改造前一致，每段用 `if` 包裹）：

```rust
pub fn build_router_with(state: AppState, assembly: RouterAssembly) -> Router {
    let namespaces = select_namespaces(&assembly);
    let openapi = build_openapi(&namespaces);          // swagger 关闭时不消费

    let mut router: Router<AppState> = Router::new();
    for ns in namespaces { router = ns.initialize(router); }

    if assembly.chat {           router = router.route("/chat", ...).route("/chat/stop", ...)
                                         .route("/chat/stream", ...).route("/chat/health", ...); }
    // multipart 两段独立（本步的拆分动作）
    if assembly.skill_multipart { router = router.merge(skill_multipart_router()); }
    if assembly.user_upload     { router = router.merge(user_upload_router()); }
    if assembly.agent_extras    { router = router.route("/agent/{id}/skills", ...).route("/agent/{id}/mcps", ...); }
    if assembly.media           { router = router.route("/media/{conversation_id}/{*path}", ...); }
    if assembly.models          { router = router.route("/models", ...); }
    if assembly.swagger         { router = router.merge(SwaggerUi::new("/swagger-ui").url("/api-docs/openapi.json", openapi)); }

    if assembly.global_auth_layer {
        router = router.layer(from_fn(role_auth));
        router = router.layer(from_fn_with_state(state.clone(), jwt_auth));
    }
    router.with_state(state)
}

/// skill multipart 组（`/skill/upload` + `/skill/preview`），独立 body 上限。
fn skill_multipart_router() -> Router<AppState> { ... }

/// 用户文件上传（`/upload/{conversation_id}`），独立 body 上限。
fn user_upload_router() -> Router<AppState> { ... }
```

---

## 调用关系

```
cli/gateway.rs ──▶ gateway::run(cfg) ──▶ build_router(state)
                                            └─▶ build_router_with(state, RouterAssembly::full())

（步骤 07 新增）
cli/open_gateway.rs ──▶ gateway::run_open(cfg) ──▶ build_router_with(state, RouterAssembly::open_subset())
                                                    └─▶ 再叠加 /open/v1 前缀 + tenant_key_auth

cli/gen_doc.rs ──▶ build_openapi(&namespaces())        （--profile full，默认）
             └──▶ build_openapi_open()                （--profile open，交付外部平台）

Namespace（举例：conversation::group()）
  ├─ .only(&[("POST","/create"), ("GET","/list"), ("GET","/{id}")])
  │     ├─ registrars  过滤：只剩 3 个路由闭包
  │     └─ doc_entries 过滤：OpenAPI 只含 3 个 operation
  └─ .initialize(router) → nest("/conversation", ...)
```

---

## 设计要点

1. **参数化不是「为了复用」，是为了「让不存在的路由真的不存在」**：ADR-057 决策 6 选择「不挂载」而非「中间件过滤」，理由是误配的最坏后果变成「多挂了一个本就开放的端点」。本步的全部意义在于让「open 进程里 `/user` handler 不存在」成为**可静态断言**的事实（步骤 07 的测试直接断言 `route_paths()` 内容）。
2. **`RouterAssembly` 用 `Vec` 而非 `HashSet`**：装配清单需要**可打印、可断言、稳定有序**（测试要逐条比对），且数量是个位数——`HashSet` 带来的查找优势毫无价值，却丢掉确定性。
3. **`/chat/health` 不进开放子集**：它是「前端心跳探测」端点（内部前端用）。开放面需要的是**独立的健康检查**（ADR-057 负面后果 5 明确要求），该端点由步骤 07 在 `/open/v1/health` 单独挂载，且**必须在鉴权层之外**。把两者合一会导致「探测端点需要 key」，运维面反而更差。
4. **开放面不挂 Swagger**：决策 3 的全部意图是「开放什么在代码里一眼可枚举」，而把 `/swagger-ui` 挂到公网等于给扫描者一张接口地图。开放子集的 OpenAPI 由 `fac gen-doc --profile open` **离线产出**后交付给外部平台（步骤 07）。这与「对外可见的接口清单要可控」一致，也是 `/api-docs` 在 `PUBLIC_PATHS` 里（免 JWT）这一既有事实的必然要求——open 进程不挂 `jwt_auth`，一旦挂 Swagger 就是完全公开。
5. **multipart 拆分必须同时做**：`/upload/{conversation_id}` 当前与 `/skill/upload`、`/skill/preview` 同处一个子路由并共享 `DefaultBodyLimit::max(100MB)`（`router.rs` 66–76 行）。若不拆，开放面要么连技能上传一起暴露，要么在 open 进程丢掉 100MB 上限（用户上传大文件会因 2MB 默认上限失败）。两段各自 `.layer(DefaultBodyLimit)`，上限值都保持 100MB——**用户文件上传本就可能大于 2MB，这是 ADR-053 已确认的现状**。
6. **`build_router` 保留为薄封装**：既有调用点（`gateway::run`）与既有测试都无需改动，降低本步的回归面。`build_router_with` 是唯一实现，避免「照抄一份」这种 ADR-057 明确拒绝的做法。
7. **`Namespace::only()` 消费 `self` 而非 `&mut self`**：与既有 builder 风格（`.endpoint()`）一致；Namespace 本就按值传递（`initialize` 也消费 `self`）。
8. **`only()` 不报错、改用 `route_paths()` 供断言**：`only()` 传入的清单可能包含不存在的端点（例如未来 conversation 改名），此时静默过滤比 panic 更合适——但必须有**可观测手段**，故提供 `route_paths()`，由步骤 07 的单元测试做「实际挂载 = 期望清单」的严格比对。**这比 `only()` 内部报错更强**：报错只能发现「清单里有不存在的」，断言能同时发现「清单外多挂的」。

---

## 验收

```bash
cargo check
cargo test --lib router_assembly
cargo test --lib namespace
cargo run -- gen-doc -o /tmp/full.yaml     # 与改造前 spec 逐字一致（回归）
```

- [ ] `RouterAssembly::full()` 装配结果与改造前 `build_router` **逐字节一致**（用 `gen-doc` 输出 diff 验证 + 既有集成测试全绿）
- [ ] `RouterAssembly::open_subset()` 的 `route_paths()` 精确等于 ADR-057 决策 4 的清单（无多、无少）
- [ ] `build_openapi_open()` 只含开放端点（8 条，全部带 `x-auth`），且不含 `update` / `delete`
- [ ] `/upload/{conversation_id}` 与 `/skill/upload` 分别可独立挂载，各自 body 上限仍为 100MB
- [ ] `swagger = false` 时 `/swagger-ui` 与 `/api-docs/openapi.json` 均不存在
- [ ] `global_auth_layer = false` 时不挂 `jwt_auth` / `role_auth`
