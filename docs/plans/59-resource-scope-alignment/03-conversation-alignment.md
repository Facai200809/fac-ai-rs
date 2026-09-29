# 步骤 03：`conversation` 资源作用域对齐（必改项）

> 文件：`src/gateway/handler/business/conversation.rs`
> 依赖：[步骤 01](./01-scope-types-and-resource-composer.md)、[步骤 02](./02-detail-update-delete-scope.md)

---

## 目标

把 `conversation` 的作用域在**一处**声明、由 `List` / `Detail` / `Update` / `Delete` 四类 View 共用，闭合「任意登录用户可按 ID 读取 / 篡改 / 删除任意租户任意用户会话」的越权。

---

## 模块结构

```
src/gateway/handler/business/conversation.rs
├── group()                 ← 改造：作用域单点声明 + 四类 View 从同一 Resource 派生
├── create_conversation()   ← 不变（create 不在范围，ADR-059 决策 6）
└── validate_agent_binding()← 不变（ADR-032 归属校验，与作用域正交）
```

---

## 核心定义

改造后的 `group()`：

```rust
use crate::gateway::handler::view::{AuthScopes, Resource};

/// 对话资源路由组，包含完整 CRUD。
///
/// **作用域单点声明**（ADR-059 决策 1）：下列 `scopes` 一处声明，由 `List` /
/// `Detail` / `Update` / `Delete` 共用——列表不可见的对话，详情 / 更新 / 删除同样不可见（404）。
pub fn group() -> Namespace<AppState> {
    let scopes = AuthScopes::tenant("tenant_id").and_user("user_id");
    let res = Resource::scoped(scopes);

    let list = res
        .list::<conversation::Entity, Conversation>()
        .description("分页查询对话列表（仅返回本人名下、本租户内的对话）");

    let detail = res
        .detail::<conversation::Entity, Conversation>()
        .description("查询单条对话（仅本人名下、本租户内）");

    // create 不纳入作用域：归属由 auth 填充（ADR-059 决策 6），仍用自定义 Endpoint
    //（可选 agent_id 的归属校验需要异步 DB 查询，声明式 Create 的同步闭包无法承载，ADR-032）
    let create = Endpoint::new(
        "/create",
        "POST",
        "创建对话（可选绑定 agent，ADR-032）",
        |s, r| Box::pin(create_conversation(s, r)),
    );

    let update = res
        .update::<conversation::Entity, UpdateConversationRequest, Conversation>(
            |model, _auth, body| {
                let mut active: conversation::ActiveModel = model.into();
                if let Some(title) = &body.title {
                    active.title = Set(title.clone());
                }
                if let Some(model_id) = body.model_id {
                    active.model_id = Set(Some(model_id.0));
                }
                if let Some(sp) = &body.system_prompt {
                    active.system_prompt = Set(Some(sp.clone()));
                }
                active
            },
        )
        .description("更新对话（仅本人名下、本租户内）");

    let delete = res
        .delete::<conversation::Entity, Conversation>()
        .description("删除对话（仅本人名下、本租户内）");

    Namespace::new("conversation", "对话管理接口", "/conversation")
        .endpoint(list)
        .endpoint(detail)
        .endpoint(create)
        .endpoint(update)
        .endpoint(delete)
}
```

删除项：`List::new().scope_tenant("tenant_id").scope_user("user_id")` 的调用形态；`use ... view::{Delete, Detail, List, Update}` 收敛为 `{AuthScopes, Resource}`。

---

## 行为变更对照

| 端点 | 改造前 | 改造后 | 依据 |
|---|---|---|---|
| `GET /conversation/list` | `tenant_id` + `user_id` 强制过滤 | **不变**（同一份作用域，同一 `to_filters`） | 决策 1 |
| `GET /conversation/{id}` | 只过滤 `deleted_at`；任意登录用户可读任意租户任意用户会话 | 追加 `tenant_id` + `user_id`；不可见 → **404** | 决策 2、4 |
| `PUT /conversation/{id}` | 只过滤 `deleted_at`；可篡改他人会话 | 同上；不可见 → **404** | 决策 2、5 |
| `DELETE /conversation/{id}` | 只过滤 `deleted_at`；可删除（软删）他人会话 | 同上；不可见 → **404** | 决策 2、5 |
| `POST /conversation/create` | 归属由 `auth` 填充 | **不变** | 决策 6 |

管理员（`tenant_admin` / `super_admin`）在四个端点上**同样只可见本人名下会话**（决策 3，与 `List` 现状一致）——无豁免分支。

---

## 调用关系

```
conversation::group()
   │
   ├─ AuthScopes::tenant("tenant_id").and_user("user_id")   ← 唯一声明点
   │
   └─ Resource::scoped(scopes)
        ├─ .list::<conversation::Entity, Conversation>()     → List  ─┐
        ├─ .detail::<...>()                                  → Detail ├─ 同一份 scopes
        ├─ .update::<...>(apply)                             → Update │
        └─ .delete::<...>()                                  → Delete ┘
                                                                       │
                                          register → to_filters(auth) ─┘
                                                 tenant_id = auth.tenant_id AND user_id = auth.user_id
```

---

## 设计要点

1. **声明点唯一，且与资源装配同处一函数。** `AuthScopes` 只出现一次，四类 View 从同一个 `Resource` 值派生；`business/` 无法为 `detail` 单独换一份 scope（`with_scopes` 模块内私有，见步骤 01 要点 2）。
2. **`create` 显式排除。** `Resource` 不提供 `create`，且此处仍用自定义 `Endpoint`——理由有二：决策 6 明确其不在范围（归属由 `auth` 填充，不存在「按 ID 访问他人资源」入口）；且其 `agent_id` 归属校验是异步的（ADR-032），声明式 `Create` 的同步 `make_active` 闭包承载不了。**`create` 的越权防护不变**：`validate_agent_binding` 保证只能绑定本租户、启用、配了 model 的 agent。
3. **`list` 的可见性语义一个字没改。** 改造把原来的两条 `scope_*` 调用换成等价声明，`to_filters` 产出同样的 `FilterItem` 序列（同一顺序：先 tenant 后 user），SQL 与改造前一致——这是「无回归」可断言的前提。
4. **管理员不豁免是刻意的一致，不是疏漏。** `List` 的 scope 本就无条件（连管理员也不豁免，见 `view.rs` 注释「强制按当前登录用户 scope（查询参数无法覆盖）」）。若这里给管理员开口，立刻回到「两端语义不一致」，正是 ADR-059 要消除的形态。
5. **与 `/media` 的差异显式保留。** `/media` 允许同租户管理员下载产物（ADR-028 Q1），本步不动它 ⇒ 出现「管理员**下载得到产物、打不开会话详情**」。这是 ADR-059 负面后果 2 明确接受的组合，**不在本步内统一**；若将来认为不合理，应对 ADR-028 独立修订。
6. **回归风险 — 前端调用点需人工确认（本仓无法静态核对）。** 前端工程不在本仓（仅有 `docs/external/frontend-integration-guide.md`），因此无法 grep 出「是否存在管理员按 ID 打开他人会话 / 篡改 / 删除」的入口。改造后这类入口会得到 404。**列入步骤 07 的「交付前待确认项」**，上线前由前端侧确认。
7. **不引入新字段、不改 DTO。** `Conversation` / `UpdateConversationRequest` 与 `spec/api-contract.md` 的响应结构均不变，仅归属判定变化（契约的措辞更新归步骤 06）。
