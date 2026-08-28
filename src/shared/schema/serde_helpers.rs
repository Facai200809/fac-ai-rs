//! 雪花 ID (de)序列化辅助（ADR-015）。
//!
//! ## 背景
//!
//! JavaScript `Number.MAX_SAFE_INTEGER`（2^53−1）无法精确表示 19 位雪花 ID（~10^18），
//! 数字传输会精度截断，前端无法读写。因此：
//! - **响应方向**（Serialize）：雪花 ID 字段 MUST 序列化为 string（`serialize_snowflake_id`）。
//! - **请求方向**（Deserialize）：前端按字符串回传 ID，后端需能解析 string，
//!   同时兼容数字（老客户端 / 内部调用），避免 422。
//!
//! 用法：
//! ```ignore
//! // 响应（i64 → string）
//! #[serde(serialize_with = "crate::shared::schema::serde_helpers::serialize_snowflake_id")]
//! #[schema(value_type = String)]
//! pub id: i64,
//!
//! // 请求（string 或 number → i64）
//! #[serde(deserialize_with = "crate::shared::schema::serde_helpers::deserialize_snowflake_id")]
//! pub provider_id: i64,
//! ```

use serde::{Deserializer, Serializer};
use std::fmt;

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

/// 把雪花 ID 从 JSON string **或 number** 反序列化为 `i64`（ADR-015）。
///
/// 前端无法精确保存 19 位雪花 ID，回传时用字符串；同时兼容数字输入
/// （老客户端 / 内部调用）。字符串非法（非数字、越界）时报错。
pub fn deserialize_snowflake_id<'de, D>(deserializer: D) -> Result<i64, D::Error>
where
    D: Deserializer<'de>,
{
    struct SnowflakeVisitor;
    impl<'de> serde::de::Visitor<'de> for SnowflakeVisitor {
        type Value = i64;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("a snowflake id as a string or an integer")
        }
        fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<i64, E> {
            Ok(v)
        }
        fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<i64, E> {
            i64::try_from(v).map_err(|_| E::custom("snowflake id 超出 i64 范围"))
        }
        fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<i64, E> {
            v.trim()
                .parse::<i64>()
                .map_err(|_| E::custom(format!("非法 snowflake id: {v:?}")))
        }
        fn visit_string<E: serde::de::Error>(self, v: String) -> Result<i64, E> {
            self.visit_str(&v)
        }
    }
    deserializer.deserialize_any(SnowflakeVisitor)
}

/// 把 `Option<i64>` 雪花 ID 从 JSON string/number 或 null 反序列化。
///
/// 配合可空外键字段（如 `group_id: Option<i64>`）。
pub fn deserialize_opt_snowflake_id<'de, D>(deserializer: D) -> Result<Option<i64>, D::Error>
where
    D: Deserializer<'de>,
{
    struct OptVisitor;
    impl<'de> serde::de::Visitor<'de> for OptVisitor {
        type Value = Option<i64>;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("an optional snowflake id as a string, an integer or null")
        }
        fn visit_none<E: serde::de::Error>(self) -> Result<Option<i64>, E> {
            Ok(None)
        }
        fn visit_unit<E: serde::de::Error>(self) -> Result<Option<i64>, E> {
            Ok(None)
        }
        fn visit_some<D2: Deserializer<'de>>(self, d: D2) -> Result<Option<i64>, D2::Error> {
            deserialize_snowflake_id(d).map(Some)
        }
        fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Option<i64>, E> {
            Ok(Some(v))
        }
        fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Option<i64>, E> {
            i64::try_from(v).map(|v| Some(v)).map_err(|_| E::custom("snowflake id 超出 i64 范围"))
        }
        fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Option<i64>, E> {
            v.trim()
                .parse::<i64>()
                .map(Some)
                .map_err(|_| E::custom(format!("非法 snowflake id: {v:?}")))
        }
        fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Option<i64>, E> {
            self.visit_str(&v)
        }
    }
    deserializer.deserialize_any(OptVisitor)
}
