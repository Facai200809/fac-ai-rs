# ADR-015：Gateway 响应雪花 ID 统一序列化为 String

> **状态**：Accepted
> **日期**：2026-08-09
> **取代**：无
> **被取代**：无
> **关联决策**：ADR-014（Gateway Chat 异步调度架构——SSE 桥接同样向前端透传 JSON）

---

## 背景与问题

项目所有实体主键和外键均使用雪花 ID（`i64`，19 位十进制，量级 ~10^18）。Gateway 层将数据库模型转为 DTO 后以 JSON 返回前端。

**核心问题**：JavaScript 的 `Number.MAX_SAFE_INTEGER`（2^53 − 1 ≈ 9.0 × 10^15），而雪花 ID（~10^18）远超此上限。前端 `JSON.parse()` / `Response.json()` 在解析超大 i64 数字时会**精度截断**：

```
实际值：7492153597132673056
前端收到：7492153597132673000   ← 末三位被置零
```

**当前 workaround（脆弱且不可持续）**：ag-console 前端（`page.tsx` 第 239–253 行）不得不放弃 `res.json()`，改用 `res.text()` 读取原始响应文本，再用正则 `/"id"\s*:\s*(\d+)/` 手动提取 ID 字段。这导致：

1. 每个含雪花 ID 的接口都要在前端手写正则提取逻辑
2. 正则只适用于平铺 JSON 结构，嵌套 / 数组中的 ID 无法覆盖
3. 新增接口 / 字段时极易遗漏，导致静默精度丢失 bug
4. 前后端类型约定不一致，降低可维护性

## 决策

**Gateway 返回给前端的所有 JSON 响应中，雪花 ID 类字段统一序列化为 JSON string 类型。**

- 范围：所有 gateway 响应 DTO（`#[derive(Serialize)]` 的 schema 结构体）中的雪花 ID 字段
- 判定标准：字段为雪花 ID（主键 / 外键，量级超 2^53）则转 String；时间戳（`created_at` / `updated_at` / `expires_at`）、小整数（`turn` / `batch` / `token_count` / `status_code` / `expires_in`）保持 i64 不变
- 边界：仅影响 gateway→前端的 JSON 序列化输出；Rust 内部类型和数据库存储保持 `i64` 不变
- SSE 流（`/chat`）：经核查，gateway SSE 桥接原样转发 redis 上的 **AG-UI wire 事件**（`AguiEnvelope`），其 ID 类字段（`threadId` / `runId` / `messageId`）天然为 String；agent 内部信封 `StreamEventEnvelope`（含 i64 `conversation_id`）在 PUBLISH 前已被翻译，**不到前端**，无需改造

### 受影响的响应 DTO 与字段（清单）

| DTO（模块） | 需转 String 的雪花 ID 字段 |
|---|---|
| `Tenant`（system） | `id` |
| `User`（system） | `id`, `tenant_id`, `group_id` |
| `Group`（system） | `id`, `tenant_id` |
| `AccessLog`（system） | `id`, `tenant_id`, `user_id` |
| `AgentLog`（system） | `id`, `tenant_id`, `conversation_id` |
| `Conversation`（chat） | `id`, `tenant_id`, `user_id` |
| `MessageRecord`（chat） | `id`, `tenant_id`, `conversation_id` |
| `MemoryRecord`（memory） | `id`, `tenant_id`, `entity_id`, `source_conversation_id`, `conversation_id` |
| `ToolExecutionRecord`（agent） | `id`, `tenant_id`, `conversation_id` |
| `LoginResponse`（system） | 嵌套 `User` 中的 ID（随 User 一同转换） |

### 备选方案对比

> 核心约束：**传到前端的 JSON 中不得出现 i64 大数字**。实现手段（改 DTO 类型 / serde 标注 / newtype）以「最小侵入且不破坏既有宏」为准，具体落地归 `docs/plans/`。

| 备选方案 | 优点 | 缺点 | 结论 |
|---------|------|------|------|
| **A. DTO 字段类型改 String** | 类型安全、显式、无 serde 魔法 | **破坏 `model_dto!` 宏**：宏生成 `From<Model>` 时逐字段直接赋值（`$field: m.$field`），i64→String 类型不匹配会编译失败；需放弃宏手写全部 `From`，或改宏并对 `Option<i64>` 字段额外 `map(Into::into)` 转换 | 放弃（侵入性高，且 DTO 丢失 i64 语义） |
| **B. serde `serialize_with` 标注** | 字段类型保持 i64，`model_dto!` 宏与全部 `From<Model>` 零改动；仅序列化输出变 String | 需逐字段标注；utoipa `ToSchema` 可能仍显示 integer，需补 `#[schema(value_type = String)]` | **采纳（推荐路径）** |
| **C. 全局 serde_json 序列化配置** | 零逐字段修改 | 影响所有 i64 字段（含时间戳 / 小整数），粒度太粗 | 放弃（副作用不可控） |

> 实现路径开放：B 为推荐路径（调研证实对 `model_dto!` 宏与全部 `From<Model>` 实现零侵入）。若 `/mas-plan` 评估后认为等效手段（如 newtype `SnowflakeId`）整体更优，可在不违背核心约束的前提下调整，但须保持对宏的兼容。

## 理由

1. **根本消除精度问题**：JSON string 不受 JS Number 精度限制，前端可直接 `res.json()` 安全解析，彻底淘汰 text + regex workaround。

2. **方案 B 对既有代码零侵入**：Rust 内部类型保持 `i64`（数据库 / ORM 层零变更），`model_dto!` 宏及全部 `From<Model>` 实现无需改动——调研证实宏以 `$($field: m.$field),*` 逐字段赋值，改 DTO 类型会令其编译失败，而 `serialize_with` 不动字段类型，仅在 JSON 边界转 String。相比方案 A，侵入性显著更低；相比方案 C 全局配置，精度可控（只影响标注字段）。

3. **与 AG-UI 协议已有实践一致**：AG-UI 的 `thread_id` 本身就是 conversation_id 的十进制字符串（ADR-012 / ADR-014 已确立此约定），雪花 ID 以 String 传输是项目既定模式，本次决策是将其推广到全部响应。

4. **前端改动量可控**：前端从 i64 数字改为 string，只需在 API 调用处做类型适配（`String` 替代 `number`）；对比为每个接口维护正则提取，长期维护成本更低。

5. **不影响请求侧**：本次仅约束响应序列化。请求 DTO 中的雪花 ID 字段仍可接收 i64 数字（serde_json 可将数字反序列化为 i64），前端可选择以数字或字符串发送。若后续需要请求侧也统一 String，可另行决策。

## 正面后果

- 前端可直接使用标准 `fetch().json()` 解析所有接口响应，消除全部 text + regex workaround
- 雪花 ID 精度问题从根源解决，不再可能因遗漏导致静默 bug
- API 响应中的 ID 字段类型统一为 string，前端 TypeScript 类型清晰
- DTO 内部 Rust 类型不变，数据库 / ORM / 业务逻辑零影响

## 负面后果与缓解

- **OpenAPI / Swagger 文档类型变化**：`ToSchema` 生成的 schema 中 ID 字段从 integer 变为 string，需确认 utoipa 能正确反映 `serialize_with` 输出类型。
  - 缓解：实现后验证 Swagger UI 文档，必要时补充 `#[schema(value_type = String)]` 标注。

- **前端已有代码适配**：ag-console 中依赖 `conversation.id` 为数字类型的代码需改为 string。
  - 缓解：变动范围小（仅 ag-console），且当前已用正则提取 string，实际只需移除 workaround 改回 `res.json()`。

- **SSE 流前端解析适配**：`StreamEventEnvelope.conversation_id` 变为 string 后，前端处理 SSE 事件中该字段需适配。
  - 缓解：前端 SSE 事件解析本身已是动态 JSON，String 类型可直接用于 Redis channel 匹配。

---

## 修订记录

| 日期 | 变更摘要 |
|------|---------|
| 2026-08-09 | 初次建档 |
| 2026-08-09 | 补充 `model_dto!` 宏调研，明确方案 A 破坏宏、方案 B 零侵入；决策实现手段改为开放，核心约束收紧为「前端 JSON 不得含 i64 大数字」 |
| 2026-08-09 | 修正受影响清单：`StreamEventEnvelope` 不到前端（agent 发布前翻译为 `AguiEnvelope`，ID 全为 String），SSE 流天然安全，无需改造 |
