//! Agent 持久化入口——ConversationContext
//!
//! [`ConversationContext`] 是 agent 层唯一的持久化通道。LoopEngine 持有
//! `Option<ConversationContext>`：有值时所有持久化走 context，无值时跳过。
//!
//! 通过 `conversation_id` 自动解析身份（tenant_id / user_id），
//! 对 agent 层完全屏蔽 sea-orm 细节。
//!
//! 设计要点（对齐方案决策 2.4）：
//! - 初始化时一次性查询 conversation 记录，缓存 tenant_id + user_id
//! - 后续所有操作复用缓存身份，不重复查询
//! - 不同操作对身份的依赖不同：save_msg 只需 tenant_id，save_memory 还需 user_id

use sea_orm::{ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, Set};

use crate::shared::db::operator;
use crate::shared::models::agent::tool_execution;
use crate::shared::models::base;
use crate::shared::models::chat::{conversation, message};
use crate::shared::models::memory::hot;
use crate::shared::schema::chat::{Message, MessageRole};

/// conversation 身份上下文（LoopEngine 初始化时创建一次，后续复用）
///
/// 这是 agent 层唯一的持久化入口。LoopEngine 持有 `Option<ConversationContext>`：
/// 有值时所有持久化走 context，无值时跳过。
pub struct ConversationContext {
    /// 数据库连接
    db: DatabaseConnection,
    /// 关联的 Conversation ID
    conversation_id: i64,
    /// 缓存的租户 ID（从 conversation 记录一次性解析）
    tenant_id: i64,
    /// 缓存的用户 ID（从 conversation 记录一次性解析）
    user_id: i64,
}

impl ConversationContext {
    /// 根据 conversation_id 查询身份（一次性 DB 查询）
    ///
    /// 从 chat_conversations 记录中读取 tenant_id 和 user_id，后续复用。
    pub async fn new(db: DatabaseConnection, conv_id: i64) -> anyhow::Result<Self> {
        let conv = conversation::Entity::find_by_id(conv_id)
            .one(&db)
            .await?
            .ok_or_else(|| anyhow::anyhow!("conversation {conv_id} 不存在"))?;

        Ok(Self {
            db,
            conversation_id: conv_id,
            tenant_id: conv.tenant_id,
            user_id: conv.user_id,
        })
    }

    /// 获取租户 ID
    pub fn tenant_id(&self) -> i64 {
        self.tenant_id
    }

    /// 获取用户 ID
    pub fn user_id(&self) -> i64 {
        self.user_id
    }

    /// 保存消息（使用缓存的 tenant_id + conversation_id）
    ///
    /// 内部组装 message ActiveModel，role / content / turn 由调用方提供。
    pub async fn save_msg(&self, msg: &Message, turn: Option<i32>) -> anyhow::Result<()> {
        let active = message::ActiveModel {
            tenant_id: Set(self.tenant_id),
            conversation_id: Set(self.conversation_id),
            role: Set(role_to_string(&msg.role)),
            content: Set(serde_json::to_value(&msg.content)?),
            token_count: Set(None),
            turn: Set(turn),
            ..Default::default()
        };
        operator::insert(&self.db, active).await?;
        Ok(())
    }

    /// 保存工具执行记录
    ///
    /// args / result_summary 会被截断到合理长度（4KB）。
    pub async fn save_tool_execution(
        &self,
        turn: i32,
        tool_name: &str,
        tool_use_id: Option<&str>,
        args: &serde_json::Value,
        result_summary: &str,
        is_error: bool,
        denied_by_hook: Option<&str>,
        duration_ms: i64,
    ) -> anyhow::Result<()> {
        let active = tool_execution::ActiveModel {
            tenant_id: Set(self.tenant_id),
            conversation_id: Set(self.conversation_id),
            turn: Set(turn),
            tool_name: Set(tool_name.into()),
            tool_use_id: Set(tool_use_id.map(String::from)),
            args: Set(Some(truncate_json(args, 4096))),
            result_summary: Set(Some(truncate_str(result_summary, 4096))),
            is_error: Set(is_error),
            denied_by_hook: Set(denied_by_hook.map(String::from)),
            duration_ms: Set(Some(duration_ms)),
            ..Default::default()
        };
        operator::insert(&self.db, active).await?;
        Ok(())
    }

    /// 保存记忆（自动使用 user_id 作为 entity_id）
    ///
    /// 写入 mem_hot 表（当前会话临时态），按 conversation_id 绑定。
    pub async fn save_memory(&self, key: &str, value: &str) -> anyhow::Result<()> {
        let active = hot::ActiveModel {
            tenant_id: Set(self.tenant_id),
            entity_id: Set(self.user_id),
            entity_type: Set("user".into()),
            key: Set(key.into()),
            value: Set(value.into()),
            conversation_id: Set(Some(self.conversation_id)),
            ..Default::default()
        };
        operator::insert(&self.db, active).await?;
        Ok(())
    }

    /// 更新对话状态（status / total_turns / total_cost_usd）
    pub async fn update_status(&self, status: &str, turns: i32, cost: f64) -> anyhow::Result<()> {
        let now = base::now_millis();
        conversation::Entity::update_many()
            .col_expr(conversation::Column::Status, sea_orm::sea_query::Expr::value(status))
            .col_expr(
                conversation::Column::TotalTurns,
                sea_orm::sea_query::Expr::value(turns),
            )
            .col_expr(
                conversation::Column::TotalCostUsd,
                sea_orm::sea_query::Expr::value(cost),
            )
            .col_expr(
                conversation::Column::UpdatedAt,
                sea_orm::sea_query::Expr::value(now),
            )
            .filter(conversation::Column::Id.eq(self.conversation_id))
            .exec(&self.db)
            .await?;
        Ok(())
    }

    /// 更新对话标题（agent 运行中自动提炼）
    pub async fn update_title(&self, title: &str) -> anyhow::Result<()> {
        let now = base::now_millis();
        conversation::Entity::update_many()
            .col_expr(conversation::Column::Title, sea_orm::sea_query::Expr::value(title))
            .col_expr(
                conversation::Column::UpdatedAt,
                sea_orm::sea_query::Expr::value(now),
            )
            .filter(conversation::Column::Id.eq(self.conversation_id))
            .exec(&self.db)
            .await?;
        Ok(())
    }
}

// ── 内部工具函数 ──

/// MessageRole → 数据库字符串
pub(crate) fn role_to_string(role: &MessageRole) -> String {
    match role {
        MessageRole::System => "system",
        MessageRole::User => "user",
        MessageRole::Assistant => "assistant",
        MessageRole::Tool => "tool",
    }
    .into()
}

/// 截断字符串到最大字节长度
pub(crate) fn truncate_str(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.into();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...(truncated)", &s[..end])
}

/// 截断 JSON Value 到最大字节长度（序列化后截断）
pub(crate) fn truncate_json(v: &serde_json::Value, max_bytes: usize) -> serde_json::Value {
    let s = v.to_string();
    if s.len() <= max_bytes {
        return v.clone();
    }
    serde_json::Value::String(truncate_str(&s, max_bytes))
}
