//! LLM usage 计费记录 DTO（ADR-061）。

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::shared::schema::SnowflakeId;

/// usage 明细行（当前用户本人的调用记录）。
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct UsageRecord {
    pub id: SnowflakeId,
    pub conversation_id: SnowflakeId,
    /// batch 内相对轮次
    pub batch: i32,
    /// 会话级累计轮次
    pub turn: i32,
    /// provider 实际请求的模型名
    pub model_name: String,
    pub input_tokens: i64,
    pub output_tokens: i64,
    /// 本次调用成本（美元；0.0 = 模型不在价格表）
    pub cost_usd: f64,
    /// 计费时点输入单价快照（元/M；0.0 = 未定价）
    pub input_price: f64,
    /// 计费时点输出单价快照（元/M；0.0 = 未定价）
    pub output_price: f64,
    /// 本次调用成本（元，按快照单价 × token 计算；出账口径）
    pub cost_cny: f64,
    pub created_at: i64,
}

impl From<crate::shared::models::usage::llm_usage::Model> for UsageRecord {
    fn from(m: crate::shared::models::usage::llm_usage::Model) -> Self {
        Self {
            id: m.id.into(),
            conversation_id: m.conversation_id.into(),
            batch: m.batch,
            turn: m.turn,
            model_name: m.model_name,
            input_tokens: m.input_tokens,
            output_tokens: m.output_tokens,
            cost_usd: m.cost_usd,
            input_price: m.input_price,
            output_price: m.output_price,
            cost_cny: m.cost_cny,
            created_at: m.created_at,
        }
    }
}

/// usage 汇总（当前用户本人的聚合）。
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct UsageSummary {
    /// 调用次数
    pub calls: i64,
    /// 输入 token 总数
    pub input_tokens: i64,
    /// 输出 token 总数
    pub output_tokens: i64,
    /// 成本总数（美元）
    pub cost_usd: f64,
    /// 成本总数（元，按计费时点快照单价结算；出账口径）
    pub cost_cny: f64,
}

/// 明细分页查询参数。
#[derive(Debug, Deserialize, ToSchema, utoipa::IntoParams)]
pub struct UsageListQuery {
    #[serde(default)]
    pub page: Option<u64>,
    #[serde(default)]
    pub per_page: Option<u64>,
}
