//! 记忆工具（memory_read / memory_write）——步骤 8
//!
//! 跨会话持久记忆。`memory_read` 读取当前会话的临时态记忆（mem_hot 表），
//! `memory_write` 写入会话级临时记忆。
//!
//! 两工具持有 `Option<DatabaseConnection>`：
//! - 有 DB 连接且 `conversation_id` 为 `Some` → 正常读写 mem_hot 表
//! - 无 DB 连接或 `conversation_id` 为 `None`（纯内存模式）→ 降级为空读/跳过
//!
//! 身份信息（`tenant_id` / `user_id` / `conversation_id`）从 [`ToolContext`] 获取。

use sea_orm::{ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, Set};

use crate::agent::tool::{Tool, ToolContext};
use crate::shared::db::operator;
use crate::shared::models::memory::hot;
use crate::shared::schema::chat::ToolResult;

use serde_json::json;

// ════════════════════════════════════════════════════════════════
// MemoryReadTool
// ════════════════════════════════════════════════════════════════

/// 读取记忆工具
///
/// 从 mem_hot 表读取当前会话的临时态记忆。
/// `conversation_id` 为 `None` 或 DB 未连接时返回空结果（纯内存模式）。
pub struct MemoryReadTool {
    /// 数据库连接（None 表示纯内存模式）
    db: Option<DatabaseConnection>,
}

impl MemoryReadTool {
    /// 创建纯内存实例（所有读取返回空结果）
    pub fn new() -> Self {
        Self { db: None }
    }

    /// 创建带 DB 连接的实例
    pub fn with_db(db: DatabaseConnection) -> Self {
        Self { db: Some(db) }
    }
}

impl Default for MemoryReadTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl Tool for MemoryReadTool {
    fn name(&self) -> &str {
        "memory_read"
    }

    fn description(&self) -> &str {
        "读取当前会话的临时记忆和用户偏好。用于回忆之前的上下文。"
    }

    fn schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "key": {
                    "type": "string",
                    "description": "记忆键名（可选，不传则返回当前会话全部记忆）"
                }
            }
        })
    }

    fn read_only(&self) -> bool {
        true // 读记忆只读，可并行
    }

    async fn call(&self, args: serde_json::Value, ctx: &ToolContext) -> ToolResult {
        // 纯内存模式：conversation_id 为 None 或 DB 未连接
        let Some(ref db) = self.db else {
            return ToolResult::ok(&ctx.session_id, "（纯内存模式，无持久记忆）");
        };
        let Some(conv_id) = ctx.conversation_id else {
            return ToolResult::ok(&ctx.session_id, "（纯内存模式，无持久记忆）");
        };

        if let Some(key) = args["key"].as_str() {
            // 按 key 读取单条
            match hot::Entity::find()
                .filter(hot::Column::ConversationId.eq(conv_id))
                .filter(hot::Column::Key.eq(key))
                .filter(hot::Column::DeletedAt.is_null())
                .one(db)
                .await
            {
                Ok(Some(record)) => ToolResult::ok(&ctx.session_id, &record.value),
                Ok(None) => ToolResult::ok(
                    &ctx.session_id,
                    format!("未找到记忆：{key}"),
                ),
                Err(e) => ToolResult::error(
                    &ctx.session_id,
                    format!("读取记忆失败：{e}"),
                ),
            }
        } else {
            // 读取当前会话全部记忆
            match hot::Entity::find()
                .filter(hot::Column::ConversationId.eq(conv_id))
                .filter(hot::Column::DeletedAt.is_null())
                .all(db)
                .await
            {
                Ok(records) => {
                    if records.is_empty() {
                        ToolResult::ok(&ctx.session_id, "（当前会话无记忆）")
                    } else {
                        let summary = records
                            .iter()
                            .map(|r| format!("- {}: {}", r.key, r.value))
                            .collect::<Vec<_>>()
                            .join("\n");
                        ToolResult::ok(&ctx.session_id, summary)
                    }
                }
                Err(e) => ToolResult::error(
                    &ctx.session_id,
                    format!("读取记忆失败：{e}"),
                ),
            }
        }
    }
}

// ════════════════════════════════════════════════════════════════
// MemoryWriteTool
// ════════════════════════════════════════════════════════════════

/// 写入记忆工具
///
/// 写入 mem_hot 表（当前会话临时态）。
/// `conversation_id` 为 `None` 或 DB 未连接时跳过写入（纯内存模式）。
pub struct MemoryWriteTool {
    /// 数据库连接（None 表示纯内存模式）
    db: Option<DatabaseConnection>,
}

impl MemoryWriteTool {
    /// 创建纯内存实例（所有写入被跳过）
    pub fn new() -> Self {
        Self { db: None }
    }

    /// 创建带 DB 连接的实例
    pub fn with_db(db: DatabaseConnection) -> Self {
        Self { db: Some(db) }
    }
}

impl Default for MemoryWriteTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl Tool for MemoryWriteTool {
    fn name(&self) -> &str {
        "memory_write"
    }

    fn description(&self) -> &str {
        "写入会话级临时记忆。用于记录当前任务的重要中间信息。"
    }

    fn schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "key": {
                    "type": "string",
                    "description": "记忆键名"
                },
                "value": {
                    "type": "string",
                    "description": "记忆内容"
                }
            },
            "required": ["key", "value"]
        })
    }

    fn read_only(&self) -> bool {
        false // 写入，串行
    }

    async fn call(&self, args: serde_json::Value, ctx: &ToolContext) -> ToolResult {
        let key = match args["key"].as_str() {
            Some(k) => k,
            None => return ToolResult::error(&ctx.session_id, "缺少 key 参数"),
        };
        let value = match args["value"].as_str() {
            Some(v) => v,
            None => return ToolResult::error(&ctx.session_id, "缺少 value 参数"),
        };

        // 纯内存模式：跳过写入
        let Some(ref db) = self.db else {
            return ToolResult::ok(
                &ctx.session_id,
                "（纯内存模式，记忆未持久化）",
            );
        };
        let Some(conv_id) = ctx.conversation_id else {
            return ToolResult::ok(
                &ctx.session_id,
                "（纯内存模式，记忆未持久化）",
            );
        };

        let active = hot::ActiveModel {
            tenant_id: Set(ctx.tenant_id),
            entity_id: Set(ctx.user_id),
            entity_type: Set("user".into()),
            key: Set(key.into()),
            value: Set(value.into()),
            conversation_id: Set(Some(conv_id)),
            ..Default::default()
        };

        match operator::insert(db, active).await {
            Ok(_) => ToolResult::ok(
                &ctx.session_id,
                format!("记忆已保存：{key}"),
            ),
            Err(e) => ToolResult::error(
                &ctx.session_id,
                format!("写入记忆失败：{e}"),
            ),
        }
    }
}
