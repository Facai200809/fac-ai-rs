use serde::{Deserialize, Serialize};

// ── 消息 ──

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

// ── 会话 ──

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    pub messages: Vec<ChatMessage>,
    #[serde(default)]
    pub turn_count: u32,
}

// ── API 请求 / 响应 ──

#[derive(Debug, Clone, Deserialize)]
pub struct CreateSessionRequest {
    pub system_prompt: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CreateSessionResponse {
    pub id: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SendMessageRequest {
    pub content: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SendMessageResponse {
    pub session_id: String,
    pub reply: String,
    pub turn_count: u32,
}
