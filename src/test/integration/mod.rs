//! 集成测试（真库冒烟）：依赖活体 PostgreSQL（已执行迁移），默认 `#[ignore]` 手动运行。
//!
//! 运行方式：
//! ```bash
//! cargo test --lib -- integration:: --ignored --nocapture
//! ```
//!
//! - [`conversation_scope_alignment`]：conversation 归属作用域对齐（越权 404 / 不因角色豁免 /
//!   写路径 DB 副作用，ADR-059 / plan 59）。
//! - [`external_identity`]：外部身份与影子账号（开户幂等 / 应用与租户隔离 / 自动开户开关 /
//!   影子账号登录 401 / 管理端列表隐藏，ADR-058 / plan 057-058）。
//! - [`open_channel_smoke`]：开放通道端到端（key 签发 → 建会话 → 隔离 / 禁用止损 /
//!   开放子集边界 / 无密钥 fail-closed，ADR-057 / plan 057-058）。

#[cfg(test)]
pub mod checkpoint_smoke;

#[cfg(test)]
pub mod chat_sse_smoke;

#[cfg(test)]
pub mod worker_smoke;

#[cfg(test)]
pub mod chat_stop_smoke;

#[cfg(test)]
pub mod mcp_doc_smoke;

#[cfg(test)]
pub mod conversation_create_agent_binding;

#[cfg(test)]
pub mod conversation_scope_alignment;

#[cfg(test)]
pub mod external_identity;

#[cfg(test)]
pub mod open_channel_smoke;

#[cfg(test)]
pub mod skill_import_smoke;

#[cfg(test)]
pub mod upload_file_smoke;

#[cfg(test)]
pub mod mcp_sse_smoke;
