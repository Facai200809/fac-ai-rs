# 步骤 05：测试（折算逻辑 + 越权闭合）

> 文件：`src/test/unit/resource_scope.rs`（新）、`src/test/integration/conversation_scope_alignment.rs`（新）、`src/test/{unit,integration}/mod.rs`
> 依赖：[步骤 02](./02-detail-update-delete-scope.md)、[步骤 03](./03-conversation-alignment.md)

---

## 目标

把 ADR-059 的验收不变量变成可执行断言：**列表可见性 = 详情可见性**，且**不可见一律 404、不以 403 区分**、**管理员不豁免**。

---

## 模块结构

```
src/test/
├── unit/
│   ├── mod.rs                          ← 登记 resource_scope
│   └── resource_scope.rs               ← 新增：AuthScopes 折算（纯逻辑，无 IO）
└── integration/
    ├── mod.rs                          ← 登记 conversation_scope_alignment
    └── conversation_scope_alignment.rs ← 新增：真库越权闭合（#[ignore]）
```

---

## 核心定义

### 单元测试 `resource_scope.rs`

无需 IO，直接断言声明 → 条件的折算（`to_filters` 为 `pub(crate)`，测试在 crate 内可见）：

```rust
use crate::gateway::handler::view::{AuthScope, AuthScopes};
use crate::gateway::middleware::jwt::AuthUser;
use crate::shared::schema::common::{FilterFunc, FilterValue};
use crate::shared::schema::system::UserRole;

/// 测试身份：tenant=7 / user=11（AuthUser 字段均为 pub）
fn auth() -> AuthUser {
    AuthUser { user_id: 11, tenant_id: 7, username: "tester".into(), role: UserRole::User }
}

#[test]
fn none_scope_yields_no_filters();          // AuthScopes::none().is_empty() && to_filters 为空

#[test]
fn tenant_scope_uses_tenant_id();           // AuthScopes::tenant("tenant_id") → 1 条 EQ，值 = 7

#[test]
fn user_scope_uses_user_id();               // AuthScopes::user("user_id") → 1 条 EQ，值 = 11

#[test]
fn combined_scope_order_is_stable();        // tenant(..).and_user(..) → [tenant_id, user_id]，顺序稳定

#[test]
fn tenant_field_name_is_kept_verbatim();    // 字段名原样保留（供 Column::from_str 解析）
```

断言要点：`FilterItem.func == FilterFunc::EQ`、`value == Some(FilterValue::Int(..))`、字段名与声明一致。**顺序稳定**是必要的——改造前后 `conversation` 的 SQL 条件顺序一致（步骤 03 设计要点 3）。

### 集成测试 `conversation_scope_alignment.rs`

沿 `conversation_create_agent_binding.rs` 的现成模式（`load_config()` / `test_db()` / `make_state()` / `build_app()` 只挂 `conversation::group()` + `jwt_auth` / `issue_token`），**不接 `role_auth`**——本步验证的是归属校验本身，不是路径级角色拦截：

```rust
// selfcheck:ignore-coverage — 集成测试需活体 PG + Redis，#[ignore] 默认跳过

#[tokio::test]
#[ignore]
async fn same_tenant_other_user_detail_is_404();

#[tokio::test]
#[ignore]
async fn same_tenant_other_user_update_is_404_and_title_unchanged();

#[tokio::test]
#[ignore]
async fn same_tenant_other_user_delete_is_404_and_not_soft_deleted();

#[tokio::test]
#[ignore]
async fn cross_tenant_access_is_404();          // GET / PUT / DELETE 三方法

#[tokio::test]
#[ignore]
async fn admin_role_is_not_exempt();            // tenant_admin 与 super_admin 均 404

#[tokio::test]
#[ignore]
async fn nonexistent_id_is_404();               // 与越权同码

#[tokio::test]
#[ignore]
async fn own_conversation_still_works();        // GET 200 / PUT 200 / DELETE 200（回归）

#[tokio::test]
#[ignore]
async fn list_still_returns_only_own();         // GET /conversation/list 只含本人名下（回归）
```

---

## 用例矩阵（越权闭合的核心断言）

| # | 身份 | 目标资源 | 方法 | 期望 | 附加断言 |
|---|---|---|---|---|---|
| 1 | 同租户本人 | 自己的会话 | GET / PUT / DELETE | 200 | PUT 后 `title` 已变；DELETE 后 `deleted_at` 非空 |
| 2 | 同租户他人 | 他人会话 | GET | **404** | 响应体不含会话任何字段；**不是 403** |
| 3 | 同租户他人 | 他人会话 | PUT | **404** | 直查 DB：`title` **未变** |
| 4 | 同租户他人 | 他人会话 | DELETE | **404** | 直查 DB：`deleted_at` **仍为 NULL** |
| 5 | 跨租户 | 他租户会话 | GET / PUT / DELETE | **404** | 同上三项附加断言 |
| 6 | `tenant_admin` | 同租户他人会话 | GET / PUT / DELETE | **404** | 证明「不因角色豁免」（决策 3） |
| 7 | `super_admin` | 同租户他人会话 | GET | **404** | 同上；与 `/media` 的豁免形成对照 |
| 8 | 任意 | 不存在的 id | GET | **404** | 与 #2 同码，不泄露存在性（决策 2） |
| 9 | 同租户本人 | 自己的会话 | GET `/conversation/list` | 200 | 只含本人名下（回归，决策 1） |

> **测试数据的构造方式**：直接经 `conversation::ActiveModel` 插入两行（本人 / 他人，同租户）+ 一行跨租户会话，`user_id` / `tenant_id` 显式 `Set`，不走 API（避免用被测端点的行为构造前置条件）。用例结束清理（沿用既有集成测试的清理写法）。

---

## 调用关系

```
unit/resource_scope.rs        ──▶ AuthScopes::to_filters ──▶ 断言 FilterItem 序列（纯函数，无 DB）
integration/…_alignment.rs    ──▶ 最小 Router（conversation namespace + jwt_auth）
                                   ├─ issue_token(不同 user/role) → 三种身份
                                   └─ oneshot 请求 → 断言状态码 + 直查 DB 副作用
```

---

## 设计要点

1. **越权用 404 而非 403 断言，且显式断言「不是 403」。** 这是决策 2 的语义要求（不泄露存在性）；若实现期有人加了 403 分支，这里必须红。
2. **写路径必须断言 DB 副作用，不能只看状态码。** 「PUT 返回 404」不足以证明没改动数据——必须直查 `title`；「DELETE 返回 404」必须直查 `deleted_at`。ADR-059 负面后果 3 把写路径纳入的收益全在这里体现。
3. **管理员用例（#6 / #7）是本步的语义哨兵。** 决策 3 选择了「不因角色豁免」，而 `/media` 恰恰对同租户管理员豁免（ADR-028）。两个用例把这条差异钉住，防止后续有人「顺手统一」而无人察觉。
4. **`list` 回归用例不可省（#9）。** 本批把 `List` 的构造 API 从 `new() + scope_*` 改成 `with_scopes(...)`，虽语义等价，但这是**改动过的代码路径**，必须有回归断言；且它同时验证「管理员也不豁免」在列表侧仍然成立。
5. **不写 `is_empty()` 分支的专属集成用例。** 步骤 04 的资源全部维持无作用域，其行为等价性由「既有集成测试全绿」+ 单元用例（`none_scope_yields_no_filters`）覆盖；为此另建活体用例性价比低。
6. **集成测试沿用 `#[ignore]` + `// selfcheck:ignore-coverage` 既有约定**（需活体 PG + Redis，默认跳过；runner 见步骤 07）。`mod.rs` 登记时同步补模块级 `//!` 说明条目，与既有风格一致。
