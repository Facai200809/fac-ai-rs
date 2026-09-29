# 步骤 02：Detail / Update / Delete 消费作用域

> 文件：`src/gateway/handler/view.rs`
> 依赖：[步骤 01](./01-scope-types-and-resource-composer.md)（`AuthScopes` / `Resource` 与新的构造 API）

---

## 目标

让 `Detail`（GET `/{id}`）、`Update`（PUT `/{id}`）、`Delete`（DELETE `/{id}`）与 `List` **共用同一份作用域**，使「列表不可见 ⇒ 按 ID 也不可见」，且不可见一律返回 `404`。

---

## 模块结构

```
src/gateway/handler/view.rs
├── Detail    （改造）  ← 新增 scopes 字段；查询追加作用域过滤
├── Update    （改造）  ← 同上（先定位再 update，定位失败即 404）
└── Delete    （改造）  ← 同上（定位失败即 404，绝不落到 soft_delete）
```

---

## 核心定义

三者的结构体字段与构造 API（形态一致）：

```rust
pub struct Detail<E, Dto> {
    pub path: &'static str,
    pub description: &'static str,
    scopes: AuthScopes,                    // ← 新增
    _phantom: PhantomData<(E, Dto)>,
}

impl<E, Dto> Detail<E, Dto> {
    /// **无默认构造**：作用域必须显式声明（`AuthScopes::none()` 表示有意不加）。
    pub(crate) fn with_scopes(scopes: AuthScopes) -> Self { ... }   // 仅供 Resource 调用
    pub fn path(mut self, path: &'static str) -> Self { ... }
    pub fn description(mut self, desc: &'static str) -> Self { ... }
}

// Update / Delete 同形：
//   Update { path, description, scopes, apply: Arc<dyn Fn(...)>, _phantom }
//   Delete { path, description, scopes, soft_delete: bool, _phantom }
//   fn with_scopes(scopes: AuthScopes) -> Self
//   Update::with_scopes 与 Update::new 的差异仅在「作用域必须显式」；
//   Update 保留「apply 闭包」参数形态（由 Resource::update 转发）
```

三者的 `EndpointRegister` 实现（以 `Detail` 为例，其余两者同一段定位逻辑）：

```rust
impl<E, Dto> EndpointRegister<AppState> for Detail<E, Dto>
where
    E: EntityTrait + SoftDeletableEntity + Send + Sync + 'static,
    E::Model: Send + Sync,
    E::Column: ColumnTrait + std::str::FromStr,        // ← 新增约束（作用域按字段名运行时解析）
    <E::PrimaryKey as sea_orm::PrimaryKeyTrait>::ValueType: From<i64>,
    Dto: From<E::Model> + Serialize + Send + Sync + 'static,
{
    fn register(&self, router: axum::Router<AppState>) -> axum::Router<AppState> {
        let scopes = self.scopes.clone();
        let handler = move |state: AppState, req: Req<NoBody, NoQuery>|
              -> BoxFuture<'static, Result<Dto, ApiError>> {
            let scopes = scopes.clone();
            Box::pin(async move {
                let path: IdPath = req.path()?;
                let auth = req.auth()?;                              // ← 归属判定所需的身份

                // 定位：软删过滤 + 作用域过滤（空作用域时完全跳过，SQL 与改造前一致）
                let mut select = E::find_by_id(path.id)
                    .filter(E::deleted_at_column().is_null());
                if !scopes.is_empty() {
                    select = select.apply_filters(&scopes.to_filters(auth))?;
                }

                // 未命中 = 不存在 或 不可见，共用同一分支 → 404（不泄露存在性）
                let model = reader::one(&state.db, select)
                    .await?
                    .ok_or_else(|| ApiError::NotFound(format!("资源 {} 不存在", path.id)))?;
                Ok(Dto::from(model))
            })
        };
        let ep = Endpoint::new(self.path, "GET", self.description, handler);
        ep.register(router)
    }
}
```

`Update` / `Delete` 的差异只在定位成功之后：

```rust
// Update
let active = apply(model, auth, body);       // 闭包签名不变：(Model, &AuthUser, &B) -> ActiveModel
let model = operator::update(&state.db, active).await?;
Ok(Dto::from(model))

// Delete
let dto = Dto::from(model.clone());
let active = model.into_active_model();
if soft_delete { operator::soft_delete(&state.db, active).await?; }
else           { operator::delete(&state.db, active).await?; }
Ok(dto)
```

`EndpointDoc`（OpenAPI 生成）**不改**：它走 `doc-only` 假 handler，与归属无关。

---

## 调用关系

```
请求 GET/PUT/DELETE /conversation/{id}
   │
   ├─ jwt_auth 中间件 → Extension<AuthUser> → Req.auth
   │
   ▼
Detail/Update/Delete::register
   │
   ├─ req.auth()?                       ← 取身份（unauthenticated → 401）
   ├─ E::find_by_id(id) + deleted_at IS NULL
   ├─ if !scopes.is_empty() → apply_filters(scopes.to_filters(auth))
   │        └─ 生成 tenant_id = ? AND user_id = ? （字段名由声明决定）
   ▼
reader::one(...) ──命中──▶ 正常返回 / 执行 update / 执行 delete
                 └─未命中──▶ ApiError::NotFound → 404
```

- 判定入口与 `List` 完全同源（同一个 `AuthScopes::to_filters`），因此「列表可见性 = 详情可见性」是**同一条规则的两个消费点**，不是两套实现。
- 三处均**不读 `auth.role`**：无 admin 分支、无 403 分支（决策 3）。

---

## 设计要点

1. **不新增错误分支。** 越权与「资源不存在」共用 `ApiError::NotFound`，这是决策 2「不可见一律 404，不得用 403 区分」的直接落地。任何「先查再判归属」的两段式写法都会产生 403，因此实现上必须是**单次带条件查询**。
2. **`Update` / `Delete` 必须先定位成功再动手。** 现状是「定位 → 改/删」，本次只在定位的 `Select` 上加过滤条件，**没有**在定位后追加归属判断——一旦追加就会引入 403 分支，破坏决策 2。
3. **新增 `E::Column: ColumnTrait + FromStr` 约束是必要的，且无扩散风险。** 作用域按字段名（字符串）运行时解析列，`FilterBuilder::apply_filters` 要求该约束。同一批 entity（`conversation` / `message` / `user` / `group` / `memory` / `access_log` / `agent_log` / `tenant`）中，凡是有 `List` 的资源**已满足**该约束；`Detail` / `Update` / `Delete` 补齐后编译面收敛，不产生新的泛型传染。
4. **管理员同样受约束（决策 3）。** 三处代码里**不存在** `if auth.role == ...` 之类分支，这是刻意的：`List` 的 scope 本就是无条件强制（其注释已写明「强制按当前登录用户 scope（查询参数无法覆盖）」），若 `Detail` 给管理员开口，两端语义立刻不一致。跨用户的查看需求由 `/media` 的同租户管理员豁免（ADR-028）**单独承载**，本步不动它。
5. **空作用域的 SQL 逐字不变。** `is_empty()` 时完全不调用 `apply_filters`，避免「无作用域」资源凭空多出一次查询构造与类型解析开销，也是步骤 04「语义等价」可断言的前提。
6. **闭包签名不变。** `Update::apply` 仍是 `Fn(E::Model, &AuthUser, &B) -> ActiveModel`；`business/` 里已有的 `apply` 闭包体（如 `conversation` 只 Set `Some` 字段）无需改动。归属已在定位阶段保证，闭包内**不得**再补归属判断。
7. **`Delete` 的硬删/软删语义不动。** 定位失败即 404，不会走到 `soft_delete` / `delete`——越权删除不可逆，这是本步闭合的最高价值项。
