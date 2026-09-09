//! MCP 多传输连接层——对外部 MCP server 的统一握手 / 工具拉取 / 工具调用能力。
//!
//! 归属：shared 公共模块（agent 运行时、gateway 管理面、cli 管理路径共同调用），
//! 保证「单一连接入口」不因各调用方所在层而异。
//! 构成：
//! - [`client`]：统一入口 `connect_and_list_tools` + `McpConnection` / `RemoteTool`
//! - [`transport`]：多传输实现（端点探测 / Streamable HTTP / legacy SSE + 错误分类）
//!
//! 依赖方向约束：本模块仅依赖 `shared::schema`（`McpTransport`）与外部 crate（rmcp 等），
//! 不依赖 agent / gateway / cli。

pub mod client;
pub mod transport;

pub use client::{McpConnection, RemoteTool};