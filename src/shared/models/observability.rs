//! AI 交互可观测日志 Entity（ADR-062）
//!
//! 每次 LLM 推理（一个 turn）产生的每个可观测元素各占一行：
//! 完整系统提示词、请求消息坐标列表、思考、正文、工具调用、工具返回、失败原因。
//! 以 `(conversation_id, batch, turn, seq)` 追溯；content 不截断（完整可还原）。
//! 旁路写入：落库失败仅 warn 不阻断推理闭环（对齐 ADR-061 语义）。

pub mod ai_interaction_log {
    use crate::shared::models::base::entity_base_with_tenant;

    entity_base_with_tenant!("ai_interaction_logs", {
        /// FK → conversations.id（定位会话）
        conversation_id: i64,
        /// 发起用户 ID（沿 conversation 解析，ADR-016 语义）
        user_id: i64,
        /// batch 内相对轮次（该次推理所在 turn，ADR-006 坐标）
        batch: i32,
        /// 会话级累计轮次（该次推理所在 turn，ADR-006 坐标）
        turn: i32,
        /// turn 内序号（从 0 递增，还原元素顺序）
        seq: i32,
        /// 消息角色：system / user / assistant / tool
        role: String,
        /// 元素类型：system_prompt / request_messages / reasoning / text / tool_call / tool_result / error
        entry_type: String,
        /// 元素内容（jsonb，不截断；形状由 entry_type 决定）
        content: serde_json::Value,
        /// provider 实际请求的模型名（请求侧条目为 None / 部分 None）
        model_name: Option<String>,
    });

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "crate::shared::models::chat::conversation::Entity",
            from = "Column::ConversationId",
            to = "crate::shared::models::chat::conversation::Column::Id"
        )]
        Conversation,
        #[sea_orm(
            belongs_to = "crate::shared::models::system::tenant::Entity",
            from = "Column::TenantId",
            to = "crate::shared::models::system::tenant::Column::Id"
        )]
        Tenant,
    }
}
