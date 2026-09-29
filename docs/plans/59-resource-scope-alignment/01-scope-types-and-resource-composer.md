# 步骤 01：作用域类型与资源级组合器

> 文件：`src/gateway/handler/view.rs`、`src/gateway/handler/mod.rs`
> 依赖：无（本步是全部后续步骤的基础）

---

## 目标

建立「作用域声明 → SQL 条件」的**唯一**承载类型（`AuthScopes`）与「同一资源四类 View 共用同一份作用域」的**唯一**构造路径（`Resource`），并把 `List` / `All` 迁移到新类型上。

---

## 模块结构

```
src/gateway/handler/
├── mod.rs        ← 补 re-export：AuthScope / AuthScopes / Resource
└── view.rs       ← 本步全部改动所在（不新增文件，见设计要点 6）
    ├── AuthScope              （由私有 enum 提升为 pub）
    ├── AuthScopes             （新增）
    ├── Resource               （新增）
    ├── List                   （改造：字段类型 + 构造函数）
    └── All                    （改造：消费作用域，取代硬编码 tenant_id）
```

---

## 核心定义

```rust
// ── 作用域声明（view.rs） ──

/// 作用域字段的取值来源：从当前登录用户的身份字段取值。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuthScope {
    /// 取 `auth.tenant_id`
    TenantId,
    /// 取 `auth.user_id`
    UserId,
}

/// 资源归属作用域声明：一组 `(字段, 取值来源)`。
///
/// **单点声明**：同一资源的作用域只在资源装配处声明一次，由 `List` / `Detail` /
/// `Update` / `Delete` 共用（ADR-059 决策 1）。禁止各 View 各自声明。
#[derive(Clone, Debug, Default)]
pub struct AuthScopes {
    items: Vec<(String, AuthScope)>,
}

impl AuthScopes {
    /// 显式声明「该资源无归属作用域」——**这是有意为之，不是遗漏**（ADR-059 决策 4）。
    pub fn none() -> Self { Self { items: Vec::new() } }

    /// 按当前租户过滤指定字段（字段名同 Entity Column 的 snake_case 名）。
    pub fn tenant(field: &'static str) -> Self { ... }

    /// 按当前登录用户过滤指定字段。
    pub fn user(field: &'static str) -> Self { ... }

    /// 链式追加租户过滤（与 [`Self::tenant`] 等价，用于组合）。
    pub fn and_tenant(mut self, field: &'static str) -> Self { ... }

    /// 链式追加用户过滤（与 [`Self::user`] 等价，用于组合）。
    pub fn and_user(mut self, field: &'static str) -> Self { ... }

    /// 是否未声明任何作用域。
    pub fn is_empty(&self) -> bool { self.items.is_empty() }

    /// 折算为查询过滤条件：`(字段, 取值来源)` → `FilterItem`（EQ，值取自身份）。
    ///
    /// **全项目唯一的「作用域 → SQL 条件」转换点**；各处一律复用，禁止自行拼 `FilterItem`。
    pub(crate) fn to_filters(&self, auth: &AuthUser) -> Vec<FilterItem> { ... }
}

// ── 资源级组合器 ──

/// 同一资源的 CRUD View 构造器：四类 View 从同一份作用域派生。
///
/// 这是「作用域单点声明、各 View 共用」的**结构性保证**——`List` / `Detail` /
/// `Update` / `Delete` 的 `with_scopes` 为模块内私有，外部只能经本类型构造。
/// `Create` 不在其中：其归属由 `auth` 填充，不存在「按 ID 访问他人资源」的入口
/// （ADR-059 决策 6）。
#[derive(Clone, Default)]
pub struct Resource {
    scopes: AuthScopes,
}

impl Resource {
    /// 无归属作用域的资源（显式声明意图，见 [`AuthScopes::none`]）。
    pub fn unscoped() -> Self { Self { scopes: AuthScopes::none() } }

    /// 带归属作用域的资源。
    pub fn scoped(scopes: AuthScopes) -> Self { Self { scopes } }

    /// 只读访问本资源的作用域（供 OpenAPI / 测试核对）。
    pub fn scopes(&self) -> &AuthScopes { &self.scopes }

    /// 分页列表 View（作用域由本资源注入）。
    pub fn list<E, Dto>(&self) -> List<E, Dto> where E: EntityTrait { ... }

    /// 全量列表 View（作用域由本资源注入）。
    pub fn all<E, Dto>(&self) -> All<E, Dto> where E: EntityTrait { ... }

    /// 详情 View。
    pub fn detail<E, Dto>(&self) -> Detail<E, Dto> { ... }

    /// 更新 View（`apply` 闭包语义不变）。
    pub fn update<E, B, Dto>(
        &self,
        apply: impl Fn(E::Model, &AuthUser, &B) -> E::ActiveModel + Send + Sync + 'static,
    ) -> Update<E, B, Dto> where E: EntityTrait { ... }

    /// 删除 View（默认软删；`hard_delete` 语义不变）。
    pub fn delete<E, Dto>(&self) -> Delete<E, Dto> { ... }
}

// ── List（改造后的构造 API） ──

impl<E, Dto> List<E, Dto> where E: EntityTrait {
    /// **无默认构造**：作用域必须显式声明（`AuthScopes::none()` 表示有意不加）。
    pub fn with_scopes(scopes: AuthScopes) -> Self { ... }

    // 迁移期间由本步删除：
    // pub fn new() -> Self            ← 移除（默认无作用域 = 隐式遗漏，与决策 4 冲突）
    // pub fn scope_user(field)        ← 移除（第二条声明路径，与决策 1「单点声明」冲突）
    // pub fn scope_tenant(field)      ← 移除
}

// ── All（改造） ──

impl<E, Dto> All<E, Dto> where E: EntityTrait {
    /// 作用域必须显式声明；**不再隐式追加 `tenant_id`**（语义变更见设计要点 3）。
    pub fn with_scopes(scopes: AuthScopes) -> Self { ... }
}
```

`List::register` 内的作用域消费（改造后，与 `All` 同形）：

```rust
let auth = req.auth()?;
let mut filters = vec![FilterItem::is_null("deleted_at")];
// 强制按当前登录用户 scope（查询参数无法覆盖）；空作用域时完全跳过，SQL 与改造前一致
if !scopes.is_empty() {
    filters.extend(scopes.to_filters(auth));
}
```

`All::register` 内：

```rust
let auth = req.auth()?;
let mut filters = vec![FilterItem::is_null("deleted_at")];
if !scopes.is_empty() {
    filters.extend(scopes.to_filters(auth));
}
```

---

## 调用关系

```
business/conversation.rs ─┐
business/message.rs       │
business/user.rs          ├─▶ Resource::{unscoped | scoped} ─▶ List / All / Detail / Update / Delete
business/tenant.rs        │                                        │
      ...                 ┘                                        └─▶ EndpointRegister::register（路由）
                                                                    └─▶ AuthScopes::to_filters(auth) ─▶ FilterItem[] ─▶ SQL
```

- 声明点：资源的 `group()` 函数（一处）。
- 消费点：各 View 的 `register`，全部经 `to_filters` 折算。
- `mod.rs` 补 re-export，使 `business/` 只需 `use crate::gateway::handler::view::{AuthScopes, Resource};`。

---

## 设计要点

1. **作用域是构造参数，不是可选配置。** 移除 `List::new()` / `All::new()` 的无参构造，改 `with_scopes(AuthScopes)`。于是「忘了声明作用域」在**编译期**不可能发生——要「不加作用域」必须写出 `AuthScopes::none()`。这正是 ADR-059 决策 4「MUST 显式声明『无 scope』是该资源的意图，而不是遗漏」的落地方式。
2. **`with_scopes` 保持模块内可见（不 `pub`）。** 外部（`business/`）只能经 `Resource` 构造四类 View，从而无法给同一资源的 `List` 与 `Detail` 配不同作用域——ADR-059 理由 2 要的「无法不对齐」由此成立。`Resource` 自身是 `pub`，`business/` 用它没有障碍。
3. **`All` 的语义变更要写清楚。** 改造前 `All` 无条件追加 `tenant_id` 过滤；改造后由调用方显式声明（`.scoped(AuthScopes::tenant("tenant_id"))`）。**当前 `All` 在全仓无使用点**（`business/` 内零引用），故零行为影响；但这是语义变更，需在 doc comment 里标注「启用前必须显式声明作用域」，避免将来有人误以为它自带租户隔离。
4. **`to_filters` 是唯一折算点。** 值一律取 `auth.tenant_id` / `auth.user_id`，`FilterFunc::EQ` + `FilterValue::Int`。把「身份字段 → 过滤值」的映射收在一处，避免各 View 重复实现（`coding-rule.md` §8「同一段代码不得在多处复制粘贴」）。
5. **不引入新依赖、不新增模块。** `FilterItem` / `FilterValue` 已在 `crate::shared::schema::common`，`FilterBuilder` 已在 `crate::shared::db::reader` 并被 `view.rs` 现有代码引用；本步只是把同一套工具收口到新类型上。
6. **不拆文件。** `AuthScopes` / `Resource` 与它们参数化的 View 同处 `view.rs`（本步新增约 120–150 行，改造后单文件约 1.1k 行）。依据 `coding-rule.md` §8：「不建议超长单文件；但若业务确有必要允许保留——同样反对为了拆分而拆分」。声明与消费相邻，review 成本最低。若后续继续增长，再考虑 `view/scope.rs` 拆分（届时需改为 `view/mod.rs` 形态）。
7. **`AuthScope` 提升为 `pub` 的理由**：`Resource::scopes()` 的返回类型需要可命名；同时让测试能直接断言作用域声明（步骤 05）。若担心暴露过广，可只 `pub` 其枚举而不能构造 `AuthScopes`——`AuthScopes.items` 保持私有，外部无法伪造。
