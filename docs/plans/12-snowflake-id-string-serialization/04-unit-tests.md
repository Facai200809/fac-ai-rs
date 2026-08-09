# 步骤 4：序列化输出类型单元测试

> 文件：`src/test/unit/snowflake_serde.rs`（新增）
> 依赖：[步骤 2](./02-system-dto.md)、[步骤 3](./03-chat-memory-agent-dto.md)
> 注册：`src/test/unit/mod.rs` 追加 `pub mod snowflake_serde;`

---

## 目标

用单测验证：雪花 ID 字段序列化为 string、时间戳 / 小整数保持数字、Option 字段正确处理（Some → string，None → null）。

---

## 模块结构

```
src/test/unit/
├── mod.rs              ← 追加 pub mod snowflake_serde;
└── snowflake_serde.rs  ← 序列化类型断言（本步骤新增）
```

---

## 核心定义（测试用例）

```rust
//! 雪花 ID 序列化验证（ADR-015）。
//!
//! 验证响应 DTO 中雪花 ID 字段输出为 JSON string，
//! 时间戳 / 小整数字段保持数字。

// 取一个超 2^53 的真实量级雪花 ID 作为测试值
const SNOWFLAKE: i64 = 7_492_153_597_132_673_056;

#[test]
fn conversation_雪花id字段序列化为string() {
    // 构造 Conversation { id: SNOWFLAKE, tenant_id: SNOWFLAKE, user_id: SNOWFLAKE, ... }
    // let json = serde_json::to_value(&conv).unwrap();
    // assert!(json["id"].is_string());
    // assert_eq!(json["id"], SNOWFLAKE.to_string());
    // assert!(json["tenant_id"].is_string());
    // assert!(json["user_id"].is_string());
    { ... }
}

#[test]
fn conversation_时间戳与小整数保持数字() {
    // assert!(json["created_at"].is_number());
    // assert!(json["updated_at"].is_number());
    // assert!(json["total_turns"].is_number());
    { ... }
}

#[test]
fn user_option雪花id_some为string_none为null() {
    // group_id = Some(SNOWFLAKE) → json["group_id"].is_string()
    // group_id = None            → json["group_id"].is_null()
    { ... }
}

#[test]
fn loginresponse_嵌套user的id为string() {
    // LoginResponse { user: User{id: SNOWFLAKE, ...}, ... }
    // assert!(json["user"]["id"].is_string());
    { ... }
}

#[test]
fn memoryrecord_option外键序列化正确() {
    // source_conversation_id / conversation_id 的 Some → string、None → null
    // expires_at（时间戳）保持数字
    { ... }
}
```

---

## 调用关系

```
cargo test --lib snowflake
    └── 构造 DTO → serde_json::to_value → 断言 Value 类型
```

---

## 设计要点

1. **用超大 i64 测试值**：必须 > 2^53（如 7_492_153_597_132_673_056），才能体现真实精度场景，小数字测不出问题。
2. **覆盖 Option 两种态**：Some → string、None → null，二者都要断言。
3. **回归保护**：时间戳 / 小整数字段断言为 number，防止误标导致的回归。
4. **遵循 test-rule**：测试独立存放在 `src/test/unit/`，中文测试函数名（与现有 `agui_schema.rs` / `base.rs` 风格一致）。
5. **不测网络**：纯 `serde_json::to_value` 序列化断言，无 DB / HTTP 依赖，单测快且稳定。
