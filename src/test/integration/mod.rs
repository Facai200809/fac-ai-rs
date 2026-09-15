//! 集成测试（真库冒烟）：依赖活体 PostgreSQL（已执行迁移），默认 `#[ignore]` 手动运行。
//!
//! 运行方式：
//! ```bash
//! cargo test --lib -- integration:: --ignored --nocapture
//! ```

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
pub mod skill_import_smoke;

#[cfg(test)]
pub mod upload_file_smoke;

#[cfg(test)]
pub mod mcp_sse_smoke;
