use serde::{Deserialize, Serialize};

/// 记忆条目
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryEntry {
    pub key: String,
    pub value: String,
    pub category: MemoryCategory,
}

/// 记忆分类
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MemoryCategory {
    UserPreference,
    ProjectInfo,
    TaskSummary,
    Other,
}

/// 写入记忆请求
#[derive(Debug, Clone, Deserialize)]
pub struct WriteMemoryRequest {
    pub key: String,
    pub value: String,
    pub category: MemoryCategory,
}

/// 查询记忆响应
#[derive(Debug, Clone, Serialize)]
pub struct QueryMemoryResponse {
    pub entries: Vec<MemoryEntry>,
}
