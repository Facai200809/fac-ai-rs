//! 项目内部测试模块（仅 `#[cfg(test)]` 下编译）。
//!
//! 子模块按测试类型划分：`unit`（单元测试）、`integration`（真库集成冒烟）、
//! `e2e`（端到端占位）、`tmp`（草稿 / 忽略用例占位）。

#[cfg(test)]
pub mod unit;

#[cfg(test)]
pub mod integration;

#[cfg(test)]
pub mod tmp;
