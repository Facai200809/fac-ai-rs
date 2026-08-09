# ADR-016：Create 端点 user_id 从 AuthUser 取，禁止从请求体读取

> **状态**：Accepted
> **日期**：2026-08-09
> **取代**：无
> **被取代**：无
> **关联决策**：ADR-015（雪花 ID 序列化），既有 auth-contract.md §5（tenant_id 同款约定）

---

## 背景与问题

项目已建立多租户隔离约定（auth-contract.md §5）：Create 端点的 `tenant_id` **MUST** 从 `AuthUser.tenant_id` 填充，客户端请求体不得包含 `tenant_id`。`active_from_body_tenant!` 宏正是此约定的代码实现。

**但 `user_id` 未遵循同样原则。** 当前多个 Create 请求 DTO 仍含 `user_id: i64` 字段，handler 从 `body.user_id` 取值写入 ActiveModel。

**安全风险**：前端可伪造任意 `user_id`，以其他用户身份创建资源（如对话）。例如用户 A 在 `POST /conversation/create` 请求体中设 `user_id = 用户B的ID`，即可在用户 B 名下创建对话——构成**越权 / 冒充漏洞**。

**根因**：`active_from_body_tenant!` 宏将 `{ user_id, title, ... }` 中的 `user_id` 视为普通业务字段从 body clone，而 `tenant_id` 单独从 auth 取。user_id 与 tenant_id 都是身份字段，处理方式不一致。

## 决策

**所有 Create 端点中绑定资源归属的 `user_id`，MUST 从 `AuthUser.user_id` 取，MUST NOT 从请求体读取。**

- 请求 DTO（`CreateXxxRequest`）中**删除** `user_id` 字段
- handler 构造 ActiveModel 时**MUST** 使用 `auth.user_id`，不得使用 `body.user_id`
- 与 `tenant_id` 处理方式完全对齐（auth-contract.md §5）

### 受影响的 DTO 与 handler

| DTO | 当前问题 | 修正 |
|-----|---------|------|
| `CreateConversationRequest`（chat） | `user_id: i64` 在 body → handler 从 `body.user_id` 取 | 删字段，handler 用 `auth.user_id` |
| `CreateAccessLogRequest`（system） | `user_id: i64` 在 body（当前无 create 端点，但 DTO 已定义） | 删字段，保持 DTO 一致性 |
| `CreateMessageRequest`（chat） | 无 user_id 字段（message 无 user_id 列），但 `conversation_id` 从 body 取无归属校验 | 本期不动（见下方"不在范围内"） |

### 不在范围内

- **`conversation_id` 归属校验**：`CreateMessageRequest.conversation_id`、`CreateAgentLogRequest.conversation_id` 从 body 取，但 conversation_id 是业务参数（指定消息属于哪个对话），不是身份字段。归属校验（验证 conversation 属于当前用户）是独立的安全增强，可另行决策。
- **`entity_id`**：`CreateMemoryRequest.entity_id` 是多态关联（可关联 user 也可关联 group），非当前用户身份绑定，不在本次范围。

### 备选方案对比

| 备选方案 | 优点 | 缺点 | 结论 |
|---------|------|------|------|
| **A. 删 DTO 字段 + handler 用 auth** | 与 tenant_id 处理完全一致；彻底杜绝伪造；前端不再需要传 user_id | 前端需适配（不再传 user_id） | **采纳** |
| **B. 保留字段但 handler 覆盖为 auth.user_id** | 前端无感 | DTO 语义误导（有字段但不用）；OpenAPI 文档生成会包含无意义字段 | 放弃 |

## 理由

1. **与 tenant_id 约定对称**：auth-contract.md §5 已确立"身份字段从 auth 取、不从 body 取"的原则。user_id 是与 tenant_id 同级的身份字段，处理方式必须一致。

2. **安全优先**：user_id 从 body 读取是可被利用的越权漏洞。方案 A 从 DTO 层面删除字段，从根源杜绝。

3. **方案 A 零运行时开销**：删除 DTO 字段后，反序列化直接忽略多余字段（serde 默认行为），前端即便仍传 user_id 也不会报错，过渡期兼容。

4. **前端改动小**：ag-console 的 `createConversation` 只需从 body 中移除 `user_id` 字段（当前 `page.tsx:220` 传了 `user_id: auth.user.id`，删掉即可）。

## 正面后果

- 从根源消除 user_id 伪造漏洞
- Create 请求 DTO 与 tenant_id 约定完全一致，降低认知负担
- auth-contract.md 安全模型更完整

## 负面后果与缓解

- **前端兼容性**：前端需停止在 create conversation 请求体中传 `user_id`。
  - 缓解：serde 默认忽略未知字段，即便前端未立即适配也不报错（仅被忽略）。

---

## 修订记录

| 日期 | 变更摘要 |
|------|---------|
| 2026-08-09 | 初次建档 |
