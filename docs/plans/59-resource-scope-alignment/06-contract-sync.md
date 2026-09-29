# 步骤 06：行为契约同步

> 文件：`spec/auth-contract.md`、`spec/api-contract.md`（`ARCHITECTURE.md` 核对无需改）
> 依赖：[步骤 03](./03-conversation-alignment.md)、[步骤 04](./04-other-resources-declaration.md)、[步骤 05](./05-tests.md)

---

## 目标

把「详情 / 更新 / 删除与列表对齐」的新语义写入行为契约，并把原先笼统的「已知限制」条目**收敛**为只描述仍存在的缺口（`message`），使契约与实现一致、不残留过期表述。

---

## 触发与判定（`coding-rule.md` §12）

- §12.1 触发：改动落在 `gateway/handler/` → **必须检查**（本步即为检查的落地）。
- §12.2 判定：**有行为变化且有明确依据**（ADR-059 决策 2/3/5）→ 直接更新对应 spec。
- 执行方式：经 `/facai-contract`（含冲突检查与验证闭环）。

---

## 契约变更清单

### `spec/auth-contract.md` §5「数据读取」

**现状（改造前）**：登记了一条「`View::Detail` / `View::Update` / `View::Delete` 未强制 `tenant_id`（已知限制）」。

**改造后改写为两段**：

1. **资源作用域语义（新）**：
   - 同一资源的归属作用域**单点声明**（`AuthScopes`），由该资源的 `List` / `Detail` / `Update` / `Delete` 共用；
   - **可见性等价**：`List` 可见的资源 MUST 可按 ID 访问，`List` 不可见的 MUST NOT 可访问；
   - 不可见一律返回 **`404`**，MUST NOT 用 `403` 区分「不存在」与「无权」；
   - 作用域**无条件强制，不因角色豁免**（与 `List` 现状一致）。`conversation` 的作用域为 `tenant_id + user_id`，故管理员在详情接口上同样只能访问本人名下会话；
   - 与 `/media` 的「同租户管理员豁免」（ADR-028）差异**显式保留**，不在本决策内统一；
   - `Create` 不在本语义内（归属由 `auth` 填充）。

2. **剩余已知限制（收敛后）**：仅 `message` 资源（`/message/{id}` 的 `GET` / `PUT` / `DELETE`）无归属作用域——其 `List` 亦未声明作用域，按 ADR-059 决策 4 维持现状；**属「收紧」范畴，需另立决策**。注：`sys_tenants` 为非多租户表，`/tenant` 资源在结构上不适用租户作用域。

### `spec/api-contract.md`

- `GET /conversation/{id}`、`PUT /conversation/{id}`、`DELETE /conversation/{id}`：补「归属校验：本租户 + 本人；不可见 / 不存在一律 404」。
- `GET /conversation/list`：**描述不变**（作用域语义未变），可不动。
- 其余资源端点：**不改**（可见范围未变）。若文档中有「详情接口不做归属校验」的通用性表述，一并按上条收敛。

### `ARCHITECTURE.md`

- 依赖方向与模块边界**不变**（本计划不新增模块、不新增跨层依赖）→ 核对无越界即可，无需改动。
- 自检命令（§3.3）无需新增：`AuthScopes` / `Resource` 均在 `gateway`（应用层）内，`FilterItem` / `FilterBuilder` 沿用既有合法方向。

### 索引与决策文档

- `decisions/` 与 `decisions/README.md`：**本步不动**（ADR-059 已建档并登记，实现阶段不改决策）。
- `todos/README.md`：本批不登记完成项（批二条目在计划生成时登记，见任务记录）。

---

## 调用关系

```
步骤 03 / 04（实现） ──▶ 本步（契约改写） ──▶ facai-selfcheck（确定性校验 + 自动修补）
                                              └─▶ 非确定性缺失保持 WARN，提示人工处理
```

---

## 设计要点

1. **不删旧条目，而是收敛它。** 原「已知限制」描述的是一类问题（Detail/Update/Delete 无归属校验）。改造后 `conversation` 部分闭合，但 `message` 仍然存在——因此**不能整条删除**，否则新契约会掩盖一个真实缺口。正确做法：把通用表述改成「资源作用域单点声明」的正面语义 + 一条只指向 `message` 的剩余限制。
2. **契约与代码同批落地，不超前登记。** 本步排在 03 / 04 / 05 之后：契约不得声称尚未实现的行为（这是本计划把 06 放在实现步之后的唯一理由）。
3. **差异显式保留，不静默统一。** 「`Detail` 不豁免管理员 / `/media` 豁免管理员」这对差异要在契约里写出来，否则将来会被当作 bug「顺手修掉」。
4. **`/tenant` 的结构性理由值得写进契约一句。** `sys_tenants` 无 `tenant_id` 列，使「为什么租户资源不参与作用域对齐」有确定性依据，避免反复被当作遗漏提出。
5. **selfcheck 的自动修补只覆盖确定性缺失**（新表名 / 迁移名登记），本步改的是**行为描述**，属非确定性 → 依赖 `/facai-contract` 人工改写，selfcheck 仅做一致性 WARN 校验。
