//! Session 管理与上下文管理（步骤 4）
//!
//! 管理一次完整的 agent 会话：持有对话历史、追踪预算消耗（轮次 + 成本）、
//! 提供工具执行上下文。Session 是 LoopEngine 的运行时状态容器。
//!
//! 设计要点：
//! - Session 不做持久化（当前阶段），仅内存持有
//! - Budget 是 Session 的内部状态，LoopEngine 通过 `is_budget_exhausted()` 查询
//! - ToolContext 每轮重新构造（turn 号会变）

use std::path::PathBuf;

use uuid::Uuid;

use crate::agent::tool::ToolContext;
use crate::shared::schema::chat::{ConversationHistory, Message};

// ════════════════════════════════════════════════════════════════
// SessionConfig（会话配置）
// ════════════════════════════════════════════════════════════════

/// 会话启动配置
#[derive(Debug, Clone)]
pub struct SessionConfig {
    /// System prompt（注入 LLM 首条 system 消息）
    pub system_prompt: String,

    /// 沙箱 workspace 路径（工具文件读写边界）
    pub workspace: PathBuf,

    /// 最大轮次（0 = 无限制）
    pub max_turns: usize,

    /// 成本上限（美元，0 = 无限制）
    pub max_cost_usd: f64,

    /// 单次工具执行超时（秒）
    pub tool_timeout_secs: u64,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            system_prompt: "你是一个通用任务助手。".into(),
            workspace: PathBuf::from("./workspace"),
            max_turns: 50,
            max_cost_usd: 5.0,
            tool_timeout_secs: 30,
        }
    }
}

// ════════════════════════════════════════════════════════════════
// Budget（预算追踪）
// ════════════════════════════════════════════════════════════════

/// 预算追踪——轮次 + 成本
#[derive(Debug, Clone, Default)]
pub struct Budget {
    /// 已执行轮次
    pub turns: usize,
    /// 已消耗成本（美元，由 Provider 层回传）
    pub cost_usd: f64,
    /// 轮次上限（0 = 无限制）
    pub max_turns: usize,
    /// 成本上限（0 = 无限制）
    pub max_cost_usd: f64,
}

impl Budget {
    /// 创建预算追踪器
    ///
    /// - `max_turns`：轮次上限，0 表示无限制
    /// - `max_cost_usd`：成本上限，0 表示无限制
    pub fn new(max_turns: usize, max_cost_usd: f64) -> Self {
        Self {
            turns: 0,
            cost_usd: 0.0,
            max_turns,
            max_cost_usd,
        }
    }

    /// 检查是否仍在预算内
    pub fn is_within(&self) -> bool {
        let turn_ok = self.max_turns == 0 || self.turns < self.max_turns;
        let cost_ok = self.max_cost_usd <= 0.0 || self.cost_usd < self.max_cost_usd;
        turn_ok && cost_ok
    }

    /// 累加一轮 + 成本
    pub fn consume(&mut self, cost: f64) {
        self.turns += 1;
        self.cost_usd += cost;
    }
}

// ════════════════════════════════════════════════════════════════
// Session（会话状态）
// ════════════════════════════════════════════════════════════════

/// 一次 agent 会话的完整状态
pub struct Session {
    /// 唯一标识
    pub id: String,
    /// 会话配置
    pub config: SessionConfig,
    /// 对话历史
    pub history: ConversationHistory,
    /// 预算追踪
    pub budget: Budget,
}

impl Session {
    /// 创建新会话
    ///
    /// 自动生成 UUID 作为 session id，以 `config.system_prompt` 初始化对话历史，
    /// 从 `config.max_turns` / `config.max_cost_usd` 初始化预算追踪。
    pub fn new(config: SessionConfig) -> Self {
        let id = Uuid::new_v4().to_string();
        let history = ConversationHistory::new(&config.system_prompt);
        let budget = Budget::new(config.max_turns, config.max_cost_usd);
        Self {
            id,
            config,
            history,
            budget,
        }
    }

    /// 追加消息到历史
    pub fn append(&mut self, msg: Message) {
        self.history.append(msg);
    }

    /// 消费一轮预算
    pub fn consume_turn(&mut self, cost: f64) {
        self.budget.consume(cost);
    }

    /// 预算是否耗尽
    pub fn is_budget_exhausted(&self) -> bool {
        !self.budget.is_within()
    }

    /// 构造工具执行上下文（传给 `Tool::call`）
    ///
    /// 注意：身份字段（conversation_id / tenant_id / user_id）当前为占位值，
    /// 步骤 4 重构 Session 时会补全真实身份注入。
    pub fn tool_context(&self) -> ToolContext {
        ToolContext {
            session_id: self.id.clone(),
            conversation_id: None,
            tenant_id: 0,
            user_id: 0,
            workspace: self.config.workspace.clone(),
            turn: self.budget.turns,
        }
    }
}
