# 步骤 04：其余资源显式声明作用域意图 + 遗留风险登记

> 文件：`src/gateway/handler/business/{message,user,group,memory,log,tenant}.rs`
> 依赖：[步骤 01](./01-scope-types-and-resource-composer.md)、[步骤 02](./02-detail-update-delete-scope.md)（可与[步骤 03](./03-conversation-alignment.md)并行）

---

## 目标

把**所有**声明式 View 的构造迁移到新 API，使「本资源有无归属作用域」在每处**显式写出**（ADR-059 决策 4：MUST 显式声明意图，而不是遗漏），同时**不改变**任何资源现有的可见范围。

---

## 涉及资源与声明结果

| 文件 | 命名空间前缀 | 声明式 View | 实体（`src/shared/models/`） | 本步声明 |
|---|---|---|---|---|
| `message.rs` | `/message` | List + Detail + Create + Update + Delete | `chat_messages`（多租户） | `Resource::unscoped()` + **遗留风险注释** |
| `user.rs` | `/user` | List + Detail + Delete（Create / Update 为自定义 handler） | `sys_users`（多租户） | `Resource::unscoped()` |
| `group.rs` | `/group` | List + Detail + Update + Delete | `sys_groups`（多租户） | `Resource::unscoped()` |
| `memory.rs` | `/memory` | List + Detail + Update + Delete ×3（cold / warm / hot） | `mem_cold` / `mem_warm` / `mem_hot`（多租户） | `Resource::unscoped()` ×3 |
| `log.rs` | `/access-log`、`/agent-log` | List + Detail ×2（只读，无 Update / Delete） | `sys_access_logs` / `sys_agent_logs`（多租户） | `Resource::unscoped()` ×2 |
| `tenant.rs` | `/tenant` | List + Detail + Update + Delete | `sys_tenants`（**非**多租户） | `Resource::unscoped()` |

各资源的迁移形态（以 `group.rs` 为例，其余同形）：

```rust
use crate::gateway::handler::view::{AuthScopes, Resource};

/// 用户组资源路由组，包含完整 CRUD（声明式 View）。
///
/// **显式声明无归属作用域**（ADR-059 决策 4）：`/group` 是管理面接口，
/// 用户组列表本就是跨用户的租户内视图，不按「当前用户」过滤。
pub fn group() -> Namespace<AppState> {
    let res = Resource::unscoped();          // ← 意图声明（不是遗漏）

    let list = res.list::<group::Entity, GroupDto>().description("分页查询用户组列表");
    let detail = res.detail::<group::Entity, GroupDto>().description("查询单条用户组");
    let update = res
        .update::<group::Entity, UpdateGroupRequest, GroupDto>(|model, _auth, body| { /* 原闭包体不变 */ })
        .description("更新用户组");
    let delete = res.delete::<group::Entity, GroupDto>().description("删除用户组");
    // ... Namespace 装配不变
}
```

“无作用域”的理由（逐个说明，写进对应文件的资源级注释）：

| 资源 | 维持无作用域的理由 |
|---|---|
| `/user`、`/group` | 管理面接口（`role_auth` 的 `ADMIN_PATHS`），其列表本就是**租户内的跨用户管理视图**，按 `user_id` 过滤会破坏管理功能（ADR-059 决策 4 明确不借机收紧管理面） |
| `/access-log`、`/agent-log` | 审计只读视图，按操作者/被操作者等维度查询，非「本人名下资源」 |
| `/memory` | 以 `entity_id` / `entity_type` 为锚点的记忆管理接口，归属口径尚未定义（ADR-058 决策 11：外部用户的记忆锚点另议） |
| `/tenant` | **结构性理由**：`sys_tenants` 是全仓唯一非多租户表（`entity_base!`，**无 `tenant_id` 列**），加 `scope_tenant` 在物理上不成立；且 `/tenant` 已由 `role_auth` 的 `SUPER_ADMIN_PATHS` 限定为超管接口 |
| `/message` | 见下「遗留风险」 |

---

## 遗留风险（必须登记，不静默吞掉）

**1）`/message` 的 Detail / Update / Delete 仍可跨租户按 ID 访问。**

`chat_messages` 是多租户表（有 `tenant_id`），但其 `List` 只声明可过滤字段 `conversation_id`、**未声明任何作用域**。按决策 4「其余资源按其 `List` 的现状对齐」，本步**维持现状**——即：

- `GET /message/{id}`、`PUT /message/{id}`、`DELETE /message/{id}` 对任意登录用户可达**任意租户**的消息行；
- 且因 `message::Create` 闭包只填 `auth.tenant_id`、**不校验 `conversation_id` 归属**，普通用户可把消息写进他人的会话（既有行为，ADR-059 决策 6 明确 `Create` 不在范围）。

这属于「**收紧**」而非「对齐」（`message` 的 `List` 本身就没有租户过滤），超出 ADR-059 授权范围。处理方式：本步在该文件加显式注释 + 步骤 06 在 `spec/auth-contract.md` 保留一条**收敛后的**已知限制条目（只描述 `message`，不再笼统说全部资源），供后续另立 ADR 闭合。

**2）`user.rs` 的 Create / Update 为自定义 handler，不在 View 框架内。**

其归属判定在 handler 内自实现，不消费 `AuthScopes`。本步只迁移其中的声明式 View（List / Detail / Delete），**不重构**这两个自定义 handler——它们不产生对称性问题（不是「同一资源的 List/Detail/Update/Delete」四件套）。

**3）其它自定义 Endpoint 同样不在范围。**

`agent` / `skill` / `llm` / `mcp` / `chat` / `media` / `upload` 全部是自定义 `Endpoint`，不参与声明式 View 的对齐。其中 `chat` 系列已有独立的 `validate_conversation_ownership`（`tenant_id` + `deleted_at` + `user_id` 匹配），`/media` 有会话归属 + 管理员同租户豁免（ADR-028）——**本步不触碰，行为不变**。

---

## 调用关系

```
6 个资源文件 × group()/access() ──▶ Resource::unscoped() ──▶ List / Detail / Update / Delete
                                                              │
                                              scopes.is_empty() == true
                                                              │
                                              register 内跳过 apply_filters
                                                              │
                                          SQL 与改造前逐字相同（零行为变更）
```

---

## 设计要点

1. **本步是「零语义变更」步。** 所有资源的可见范围在改造前后完全一致；变的只是「无作用域」从**隐式默认**（构造时为 `vec![]`）变成**显式声明**（`AuthScopes::none()` 写在构造处）。因此不为其单独写测试，其正确性由「改造后既有测试全绿 + 步骤 05 的 `list` 回归用例」保证。
2. **每个资源必须留下理由注释。** 决策 4 要的是「显式声明是该资源的**意图**」。仅写 `Resource::unscoped()` 而不写为什么，等于把遗漏换了个写法；注释内容按上表逐资源落地，使未来 reviewer 能判断该意图是否仍然成立。
3. **不借机收紧（决策 4）。** 一律加租户过滤会把管理面一起卷进来（用户 / 租户 / 用户组 / 日志本就是跨用户视图），风险与收益不匹配——ADR-059 备选方案 E 已明确放弃。`/tenant` 更是在物理上不可行（无 `tenant_id` 列）。
4. **`/message` 的处理方式是本步最需要 review 的一点。** 它是**唯一**一个「有 `tenant_id` 列、但既不声明作用域、又开着写路径」的资源，且其 `List` 也不做租户过滤，因此本步无法用「与 List 对齐」自洽地补上它。按决策 4 维持 + 显式登记是**授权内**的正确做法；但要明确它是**已知且已登记的缺口**，不是被忽略。
5. **不改各资源的 DTO / 路由 / 描述文案的语义。** 仅 `description` 允许按需补充「（不含归属作用域）」这类说明；响应结构与路径不变，避免与 `spec/api-contract.md` 产生非预期差异。
