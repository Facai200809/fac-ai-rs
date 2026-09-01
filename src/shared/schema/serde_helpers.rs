//! 雪花 ID（de）序列化（ADR-015）。
//!
//! ## 背景
//!
//! JavaScript `Number.MAX_SAFE_INTEGER`（2^53−1）无法精确表示 19 位雪花 ID（~10^18），
//! 数字传输会精度截断，前端无法读写。因此所有跨 wire 的雪花 ID 字段统一使用
//! [`SnowflakeId`] 新类型：
//! - **响应方向**（Serialize）：恒序列化为 string
//! - **请求方向**（Deserialize）：接受 string **或** number（兼容老客户端 / 内部调用）
//!
//! ## 使用约束（架构红线）
//!
//! `shared/schema/` 下凡「id / *_id」字段 MUST 声明为 [`SnowflakeId`]（或
//! `Option<SnowflakeId>`），**禁止**裸 `i64`，也**禁止**再引入逐字段
//! `#[serde(serialize_with/deserialize_with)]` ——序列化方向由本类型天然保证为字符串，
//! 杜绝「忘记加 serde 属性导致精度截断」的复发。

use serde::de;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::borrow::Cow;
use std::fmt;
use utoipa::openapi::{ObjectBuilder, RefOr, Schema, Type};
use utoipa::{PartialSchema, ToSchema};

// ════════════════════════════════════════════════════════════════
// SnowflakeId：wire 层雪花 ID 新类型（ADR-015 / 架构红线）
// ════════════════════════════════════════════════════════════════

/// 雪花 ID 新类型——wire 层（HTTP JSON / SSE）统一按十进制字符串传输。
///
/// JS `Number` 只能精确表示到 `2^53−1`（≈9.007e15），而 19 位雪花 ID（~1e18）
/// 会精度截断，前端无法以 JSON number 读写。使用本类型后：
/// - **序列化**恒为 string（`Serialize` 输出十进制字符串）
/// - **反序列化**接受 string **或** number（兼容老客户端 / 内部调用）
/// - 内部仍存 `i64`，经 `.0` / `From<i64>` / `From<SnowflakeId> for i64` 与 DB 层互转
///
/// **DTO 红线**：`shared/schema/` 下凡「id / *_id」字段 MUST 用本类型（或
/// `Option<SnowflakeId>`），禁止裸 `i64` / `#[serde(...)]` 逐字段标注——序列化方向
/// 由本类型天然保证为字符串，杜绝「忘记加 serde 属性导致精度截断」的复发。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct SnowflakeId(pub i64);

impl Serialize for SnowflakeId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0.to_string())
    }
}

impl<'de> Deserialize<'de> for SnowflakeId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct SnowflakeVisitor;
        impl<'de> de::Visitor<'de> for SnowflakeVisitor {
            type Value = SnowflakeId;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a snowflake id as a string or an integer")
            }
            fn visit_i64<E: de::Error>(self, v: i64) -> Result<SnowflakeId, E> {
                Ok(SnowflakeId(v))
            }
            fn visit_u64<E: de::Error>(self, v: u64) -> Result<SnowflakeId, E> {
                i64::try_from(v)
                    .map(SnowflakeId)
                    .map_err(|_| E::custom("snowflake id 超出 i64 范围"))
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<SnowflakeId, E> {
                v.trim()
                    .parse::<i64>()
                    .map(SnowflakeId)
                    .map_err(|_| E::custom(format!("非法 snowflake id: {v:?}")))
            }
            fn visit_string<E: de::Error>(self, v: String) -> Result<SnowflakeId, E> {
                self.visit_str(&v)
            }
        }
        deserializer.deserialize_any(SnowflakeVisitor)
    }
}

impl From<i64> for SnowflakeId {
    fn from(v: i64) -> Self {
        SnowflakeId(v)
    }
}

impl From<SnowflakeId> for i64 {
    fn from(v: SnowflakeId) -> Self {
        v.0
    }
}

impl fmt::Display for SnowflakeId {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// OpenAPI 中把雪花 ID 渲染为 string（等价于原逐字段 `#[schema(value_type = String)]`）。
impl PartialSchema for SnowflakeId {
    fn schema() -> RefOr<Schema> {
        ObjectBuilder::new()
            .schema_type(Type::String)
            .description(Some(
                "雪花 ID，十进制字符串（JS 无法精确表示 19 位整数，见 ADR-015）",
            ))
            .into()
    }
}

impl ToSchema for SnowflakeId {
    fn name() -> Cow<'static, str> {
        Cow::Borrowed("SnowflakeId")
    }
}
