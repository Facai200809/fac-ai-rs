//! 雪花 ID 序列化辅助——把 i64 序列化为 JSON string（ADR-015）。
//!
//! 仅用于 Serialize 方向（响应序列化），不提供 deserialize_with：
//! 请求 DTO 反序列化仍按 i64（数字）解析。
//!
//! ## 背景
//!
//! JavaScript `Number.MAX_SAFE_INTEGER`（2^53−1）无法精确表示 19 位雪花 ID（~10^18），
//! 数字传输会精度截断。所有 gateway 响应 DTO 中的雪花 ID 字段 MUST 序列化为 string。
//!
//! 用法：
//! ```ignore
//! #[serde(serialize_with = "crate::shared::schema::serde_helpers::serialize_snowflake_id")]
//! #[schema(value_type = String)]
//! pub id: i64,
//! ```

use serde::Serializer;

/// 把 `i64` 雪花 ID 序列化为 JSON string。
///
/// 配合字段标注 `#[serde(serialize_with = "...::serialize_snowflake_id")]`。
pub fn serialize_snowflake_id<S>(v: &i64, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    serializer.serialize_str(&v.to_string())
}

/// 把 `Option<i64>` 雪花 ID 序列化为 JSON string（`None` → JSON `null`）。
///
/// 用于可空外键字段（如 `group_id: Option<i64>`）。
pub fn serialize_opt_snowflake_id<S>(
    v: &Option<i64>,
    serializer: S,
) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    match v {
        Some(id) => serializer.serialize_some(&id.to_string()),
        None => serializer.serialize_none(),
    }
}
