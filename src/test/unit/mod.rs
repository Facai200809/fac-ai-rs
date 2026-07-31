//! 单元测试入口。
//!
//! 仅负责按功能点登记子模块，测试用例见各子文件：
//! - [`config`]：`shared/config` 模块（配置校验等）。
//! - [`migration`]：`migration` 模块（索引命名、关联声明完整性等）。

pub mod config;

// migration 模块仅在 gateway / worker feature 下编译
#[cfg(any(feature = "gateway", feature = "worker"))]
pub mod migration;
