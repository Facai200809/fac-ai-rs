# 步骤 6：前端 text+regex workaround 清理（SHOULD）

> 文件：`ag-console/app/page.tsx`
> 依赖：[步骤 2](./02-system-dto.md)、[步骤 3](./03-chat-memory-agent-dto.md)（后端已输出 string ID）

---

## 目标

后端响应雪花 ID 已为 string 后，前端可移除 `res.text()` + 正则提取的 workaround，改回标准 `res.json()`，彻底消除脆弱的字符串匹配逻辑。

---

## 改动点

`ag-console/app/page.tsx` 的 `createConversation`（当前第 239–253 行）：

```ts
// 改前（workaround）：res.text() + 正则 /"id"\s*:\s*(\d+)/
const raw = await res.text();
const idMatch = raw.match(/"id"\s*:\s*(\d+)/);
// ...

// 改后（后端已输出 string，无精度丢失）：
const data = await res.json();
setConversation({
  id: data.id,        // 现为 string
  title: data.title,
  model: data.model,
});
```

同步：`Conversation` 类型定义中 `id` 字段类型标注为 `string`（若原为 `number`）。

---

## 调用关系

```
后端 DTO serialize_with (步骤 02)
    └── 响应 "id": "7492..." (string)
            └── 前端 res.json() 精确解析 → 移除正则 workaround
```

---

## 设计要点

1. **SHOULD 而非 MUST**：按 ADR-011，ag-console 不纳入 Rust 治理 / selfcheck 范围。本步骤为前端独立管线，建议执行但不阻塞后端验收。
2. **双向提交分离**：前端改动单独提交，不与 Rust 后端改动混入同一 commit（ADR-011 约定）。
3. **threadId 传参兼容**：`CopilotKit threadId={String(conversation.id)}` 中 `id` 已是 string，`String()` 包裹无害，可保留或简化。
4. **登录响应适配**：`LoginResponse.user.id` 同样变为 string，前端 `AuthState.user.id` 类型应同步改为 string（用于 `createConversation` 请求体的 `user_id` 字段——注意请求体仍可发 string 或 number，后端按 i64 解析）。
