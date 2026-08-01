//! 对话模块 DTO。
//!
//! 与 `models/chat` 的 DB Entity 一一对应。同时保留 agent 运行时类型
//! （`ChatRole` / `ChatMessage` / `Session`），二者职责不同：
//! - agent 运行时类型：LLM 交互过程中的内存结构
//! - DB 映射 DTO：持久化 + API 对外传输

use serde::{Deserialize, Serialize};

// ── agent 运行时类型 ──

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatRole {
    User,
    Assistant,
    System,
    Tool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: ChatRole,
    pub content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    pub messages: Vec<ChatMessage>,
    #[serde(default)]
    pub turn_count: u32,
}

// ── DB 映射 DTO ──

/// 对话
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Conversation {
    pub id: i64,
    pub tenant_id: i64,
    pub user_id: i64,
    pub title: String,
    pub model: String,
    pub system_prompt: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// 对话消息（持久化记录）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub id: i64,
    pub tenant_id: i64,
    pub conversation_id: i64,
    pub role: String,
    pub content: String,
    pub token_count: Option<i32>,
    pub created_at: i64,
    pub updated_at: i64,
}
