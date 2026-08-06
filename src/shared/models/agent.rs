//! Agent 运行时 Entity 定义。
//!
//! `agent_tool_executions` 表存储结构化的工具执行审计记录，
//! 支持按 conversation 回放完整执行轨迹、按工具统计成功率、按耗时分析瓶颈。
//! `agent_run_snapshots` 表存储每 conversation 的最新 run 快照，
//! 是事务性 checkpoint（演进重构步骤 1）的落盘点。

/// 工具执行审计表
pub mod tool_execution {
    use crate::shared::models::base::entity_base_with_tenant;

    entity_base_with_tenant!("agent_tool_executions", {
        conversation_id: i64,
        turn: i32,
        tool_name: String,
        tool_use_id: Option<String>,
        args: Option<Json>,
        result_summary: Option<String>,
        is_error: bool,
        denied_by_hook: Option<String>,
        duration_ms: Option<i64>,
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

/// run 快照表——每 conversation 一份最新 run 快照（事务性 checkpoint 落盘点）
///
/// `status` / `turn` / `cost_usd` 记录执行现场，崩溃恢复时据此还原 Budget；
/// `state` 为扩展状态（挂起调用清单等，演进重构步骤 4 使用）。
pub mod run_snapshot {
    use crate::shared::models::base::entity_base_with_tenant;

    entity_base_with_tenant!("agent_run_snapshots", {
        conversation_id: i64,
        status: String,
        turn: i32,
        cost_usd: f64,
        state: Option<Json>,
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
