//! MCP 传输子模块——多传输（Streamable HTTP + legacy SSE）+ 端点探测 + 错误分类。
//!
//! 模块组成：
//! - [`probe`]：端点探测 `probe_transport` + 传输错误分类 `McpConnectError`（含 `is_retryable`/`hint`）
//! - [`streamable_http`]：Streamable HTTP 握手封装（错误 → `McpConnectError`）
//! - [`sse`]：HTTP+SSE 向后兼容（legacy SSE）客户端传输（`Transport` trait 实现）
//!
//! 依赖方向约束：本模块仅依赖 `shared::schema`（`McpTransport`），不依赖 agent / gateway / cli。

pub mod probe;
pub mod sse;
pub mod streamable_http;

pub use probe::{McpConnectError, TransportKind};