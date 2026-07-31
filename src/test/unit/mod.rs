//! 单元测试入口。
//!
//! 仅负责按功能点登记子模块，测试用例见各子文件：
//! - [`config`]：`shared/config` 模块（配置校验、url 编码）。
//! - [`base`]：`shared/models/base` 模块（雪花 ID、时间戳）。
//! - [`pagination`]：`shared/schema/common` 模块（分页边界、offset）。
//! - [`error`]：`shared/trace/error` 模块（AppError 转换、Display）。
//! - [`migration`]：`migration` 模块（索引命名、关联声明完整性）。

pub mod config;
pub mod error;
pub mod pagination;

// base 依赖 shared::models，migration 依赖 shared::models + shared::db，
// 均仅在 gateway / worker feature 下编译
#[cfg(any(feature = "gateway", feature = "worker"))]
pub mod base;

#[cfg(any(feature = "gateway", feature = "worker"))]
pub mod migration;
