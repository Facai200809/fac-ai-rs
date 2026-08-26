//! Schema 层：API 请求 / 响应 DTO 定义。
//!
//! 与 `models/`（DB Entity）严格分离，不含数据库逻辑。
//! 提供 [`model_dto!`] 宏生成 Entity Model → DTO 的 `From` 实现。

pub mod agent;
pub mod agui;
pub mod artifact;
pub mod common;
pub mod chat;
pub mod llm;
pub mod memory;
pub mod mcp;
pub mod serde_helpers;
pub mod skill;
pub mod stream;
pub mod system;

// ── 宏 ──

/// 生成 Entity Model → DTO 的 `From` 实现。
///
/// 用于声明式 CRUD View 的自动 Model → DTO 转换。
/// 仅需指定 DTO 类型、Model 类型路径和字段名列表，宏自动生成逐字段映射。
///
/// # 示例
/// ```ignore
/// model_dto!(Message, crate::shared::models::chat::message::Model, {
///     id, tenant_id, conversation_id, role, content, token_count, created_at, updated_at
/// });
/// ```
macro_rules! model_dto {
    ($dto:ident, $model:ty, { $($field:ident),* $(,)? }) => {
        impl From<$model> for $dto {
            fn from(m: $model) -> Self {
                $dto {
                    $($field: m.$field),*
                }
            }
        }
    };
}
pub(crate) use model_dto;