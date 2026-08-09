# 步骤 1：serde 雪花 ID 序列化辅助模块

> 文件：`src/shared/schema/serde_helpers.rs`
> 依赖：无（基础类型，本计划基石）

---

## 目标

新建独立模块，提供两个 serde `serialize_with` 函数，把 i64 雪花 ID 序列化为 JSON string，且不触碰字段本身的 i64 类型。

---

## 模块结构

```
src/shared/schema/
├── mod.rs              ← 新增 pub mod serde_helpers;
└── serde_helpers.rs    ← 两个 pub fn（本步骤新增）
```

---

## 核心定义

```rust
//! 雪花 ID 序列化辅助——把 i64 序列化为 JSON string（ADR-015）。
//!
//! 仅用于 Serialize 方向（响应序列化），不提供 deserialize_with：
//! 请求 DTO 反序列化仍按 i64（数字）解析。

use serde::Serializer;

/// 把 `i64` 雪花 ID 序列化为 JSON string。
///
/// 配合字段标注 `#[serde(serialize_with = "...::serialize_snowflake_id")]`。
pub fn serialize_snowflake_id<S: Serializer>(v: &i64, s: S) -> Result<S::Ok, S::Error> {
    // 将 i64 转十进制字符串后序列化为 JSON string
    { ... }
}

/// 把 `Option<i64>` 雪花 ID 序列化为 JSON string（None → null）。
///
/// 用于可空外键字段（如 `group_id: Option<i64>`）。
pub fn serialize_opt_snowflake_id<S: Serializer>(
    v: &Option<i64>,
    s: S,
) -> Result<S::Ok, S::Error> {
    // Some(id) → serialize_some(&id.to_string())
    // None    → serialize_none()
    { ... }
}
```

---

## 调用关系

```
DTO 字段 #[serde(serialize_with)]
    └── serde_helpers::serialize_snowflake_id
            └── serializer.serialize_str(i64.to_string())
```

---

## 设计要点

1. **只做 Serialize，不做 Deserialize**：ADR-015 仅约束响应序列化。请求 DTO（如 `CreateConversationRequest.user_id`）保持反序列化为 i64，不加 `deserialize_with`，避免请求侧行为变化。
2. **Option 单独函数**：serde 的 `serialize_with` 对 `Option<i64>` 字段，函数签名接收 `&Option<i64>`，无法复用 `&i64` 函数，故拆出 `serialize_opt_snowflake_id`。
3. **叶子模块零新增依赖**：`serde_helpers` 仅依赖 `serde`（已是 schema 模块既有依赖），不引入新 crate，符合 ARCHITECTURE §2 schema 叶子定位。
4. **复用优先**：计划阶段已全局搜索 `src/`，确认无现成的雪花 ID 序列化函数，故新建合理（非重复造轮子）。
