//! API 统一错误类型。
//!
//! gateway 层专用，实现 [`axum::response::IntoResponse`]，将业务错误映射为 HTTP 响应。
//! 与 `shared` 层解耦：`shared` 不持有 web 概念，HTTP 语义归属 gateway。

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

/// API 统一错误类型。
///
/// - `Validation`：反序列化失败，框架自动产生 → **422**
/// - `Unauthorized`：未认证或认证失败 → **401**
/// - `Forbidden`：已认证但无权操作（越权 / 资源超出可见性入口）→ **403**
/// - `NotFound`：资源不存在，handler 手动返回 → **404**
/// - `Internal`：内部错误（DB、IO 等）→ **500**
#[derive(Debug)]
pub enum ApiError {
    /// 422 - 参数反序列化失败
    Validation(String),
    /// 401 - 未认证或认证失败（token 缺失 / 失效 / 用户名密码错误）
    Unauthorized(String),
    /// 403 - 已认证但无权限（非本人 owner 的 Private 资源 / mcp global 等越权）
    Forbidden(String),
    /// 404 - 资源不存在
    NotFound(String),
    /// 500 - 内部错误
    Internal(anyhow::Error),
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        match self {
            ApiError::Validation(msg) => (StatusCode::UNPROCESSABLE_ENTITY, msg).into_response(),
            ApiError::Unauthorized(msg) => (StatusCode::UNAUTHORIZED, msg).into_response(),
            ApiError::Forbidden(msg) => (StatusCode::FORBIDDEN, msg).into_response(),
            ApiError::NotFound(msg) => (StatusCode::NOT_FOUND, msg).into_response(),
            ApiError::Internal(e) => {
                tracing::error!(error = %e, "handler 执行失败");
                (StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error").into_response()
            }
        }
    }
}

// 反序列化错误 → Validation (422)
impl From<serde_json::Error> for ApiError {
    fn from(e: serde_json::Error) -> Self {
        ApiError::Validation(e.to_string())
    }
}
impl From<serde_urlencoded::de::Error> for ApiError {
    fn from(e: serde_urlencoded::de::Error) -> Self {
        ApiError::Validation(e.to_string())
    }
}

// 数据库错误 → Internal (500)
impl From<sea_orm::DbErr> for ApiError {
    fn from(e: sea_orm::DbErr) -> Self {
        ApiError::Internal(e.into())
    }
}

// anyhow 错误 → Internal (500)
//
// shared::db 的 reader / operator 返回 anyhow::Result，handler 中用 `?` 向上传播时
// 自动转换。避免在每个 handler 手写 .map_err()。
impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> Self {
        ApiError::Internal(e)
    }
}
