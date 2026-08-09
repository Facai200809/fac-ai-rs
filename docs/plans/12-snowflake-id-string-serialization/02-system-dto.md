# 步骤 2：system 模块 DTO 字段标注

> 文件：`src/shared/schema/system.rs`
> 依赖：[步骤 1](./01-serialize-helpers.md)

---

## 目标

为 system.rs 的 5 个响应 DTO 中所有雪花 ID 字段加 `serialize_with` + `schema(value_type=String)` 双标注。

---

## 受影响字段清单

| DTO | 雪花 ID 字段（i64） | Option 雪花 ID 字段 |
|-----|---------------------|----------------------|
| `Tenant` | `id` | — |
| `User` | `id`, `tenant_id` | `group_id: Option<i64>` |
| `Group` | `id`, `tenant_id` | — |
| `AccessLog` | `id`, `tenant_id`, `user_id` | — |
| `AgentLog` | `id`, `tenant_id`, `conversation_id` | — |

> `User` 嵌入 `LoginResponse`，标注后登录响应一并生效。
> 时间戳（`created_at` / `updated_at`）、小整数（`status_code` 等）**不动**。

---

## 核心定义（标注示例）

```rust
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct User {
    #[serde(serialize_with = "crate::shared::schema::serde_helpers::serialize_snowflake_id")]
    #[schema(value_type = String)]
    pub id: i64,

    #[serde(serialize_with = "crate::shared::schema::serde_helpers::serialize_snowflake_id")]
    #[schema(value_type = String)]
    pub tenant_id: i64,

    pub username: String,
    pub role: UserRole,
    pub email: Option<String>,
    pub phone: Option<String>,
    pub display_name: Option<String>,

    #[serde(serialize_with = "crate::shared::schema::serde_helpers::serialize_opt_snowflake_id")]
    #[schema(value_type = Option<String>)]
    pub group_id: Option<i64>,

    pub status: String,
    pub created_at: i64,   // 时间戳，不动
    pub updated_at: i64,   // 时间戳，不动
}
```

其余 4 个 DTO（Tenant / Group / AccessLog / AgentLog）按字段清单同样标注。

---

## 调用关系

```
gateway handler → 返回 User DTO
    └── serde JSON 序列化 → 命中字段 serialize_with → 输出 "id": "123..." (string)
    └── From<Model>（model_dto! 宏 / 手写）→ 字段类型仍 i64，零改动
```

---

## 设计要点

1. **字段类型不变**：`id: i64` 保持，`model_dto!` 宏生成的 `id: m.id` 仍编译通过（ADR-015 调研结论）。
2. **请求 DTO 不动**：`CreateUserRequest` / `UpdateUserRequest` / `CreateTenantRequest` 等仅 derive Deserialize，不是响应体，无需标注。
3. **utoipa 双标注缺一不可**：`#[serde(serialize_with)]` 控制实际 JSON 输出；`#[schema(value_type=String)]` 控制 Swagger 文档类型。漏加后者会导致文档显示 integer 而实际是 string，误导前端集成。
4. **Option 字段 schema**：用 `#[schema(value_type = Option<String>)]` 与 `serialize_opt_snowflake_id` 配对。
