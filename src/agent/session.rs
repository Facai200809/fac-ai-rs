//! Session 管理与上下文管理（步骤 4）
//!
//! 管理一次完整的 agent 会话：持有对话历史、追踪预算消耗（轮次 + 成本）、
//! 提供工具执行上下文。Session 是 LoopEngine 的运行时状态容器。
//!
//! 设计要点：
//! - Session 是纯内存状态容器，不持有 DB 连接
//! - conversation_id 为 Option：有值时启用持久化，无值时纯内存运行（测试场景）
//! - workspace 按 conversation 隔离：`{workspace_root}/conv-{conversation_id}/`
//! - Budget 是 Session 的内部状态，LoopEngine 通过 `is_budget_exhausted()` 查询

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use sea_orm::DatabaseConnection;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::agent::store::{load_recent_messages, CheckpointRestore};
use crate::agent::tool::ToolContext;
use crate::shared::schema::chat::{ContentBlock, ConversationHistory, Message, MessageRole};

// ════════════════════════════════════════════════════════════════
// RunStatus / SuspendedCall（演进重构步骤 4：HITL 挂起）
// ════════════════════════════════════════════════════════════════

/// run 生命周期状态（简化版 RunStatus，对应 `agent-contract.md` §5）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunStatus {
    /// 正在执行步骤
    Running,
    /// 挂起，等待外部决策（ask_user / Hook Suspend）
    Waiting,
    /// 终态
    Done,
}

/// 一个挂起中的工具调用（HITL）
///
/// 随 checkpoint 持久化到 `agent_run_snapshots.state`（`{"suspended_calls": [...]}`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SuspendedCall {
    /// 对应 LLM 分配的调用 ID
    pub tool_use_id: String,
    /// 工具名称
    pub tool_name: String,
    /// 调用参数
    pub args: serde_json::Value,
}

// ════════════════════════════════════════════════════════════════
// SessionConfig（会话配置）
// ════════════════════════════════════════════════════════════════

/// 会话启动配置
///
/// 由上层（agent run 命令 / gateway）从 AppConfig + DB Conversation 记录组装。
/// Session 消费此配置后，根据 conversation_id 派生出隔离 workspace 路径。
#[derive(Debug, Clone)]
pub struct SessionConfig {
    /// System prompt（注入 LLM 首条 system 消息）
    pub system_prompt: String,

    /// workspace 根目录（运行时拼接 conversation_id 得到隔离路径）
    pub workspace_root: PathBuf,

    /// 最大轮次（0 = 无限制）
    pub max_turns: usize,

    /// 成本上限（美元，0 = 无限制）
    pub max_cost_usd: f64,

    /// 单次工具执行超时（秒）
    pub tool_timeout_secs: u64,

    /// 滑动窗口大小（热区保留的最大 turn 数），默认 20
    pub max_context_window: usize,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            system_prompt: "你是一个通用任务助手。".into(),
            workspace_root: PathBuf::from("./workspace"),
            max_turns: 50,
            max_cost_usd: 5.0,
            tool_timeout_secs: 30,
            max_context_window: 20,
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
// Workspace 隔离策略
// ════════════════════════════════════════════════════════════════

/// workspace 隔离路径：`{workspace_root}/conv-{conversation_id}/`
fn derive_workspace(root: &Path, conversation_id: i64) -> PathBuf {
    root.join(format!("conv-{conversation_id}"))
}

// ════════════════════════════════════════════════════════════════
// Session（会话状态）
// ════════════════════════════════════════════════════════════════

/// 一次 agent 会话的完整状态
///
/// Session 是纯内存对象，不持有 DB 连接。持久化由 LoopEngine 通过
/// ConversationContext 完成（当 conversation_id 存在时）。
pub struct Session {
    /// 运行时唯一标识（UUID，用于日志追踪，与 conversation_id 不同）
    pub id: String,

    /// 关联的数据库 Conversation ID（雪花 ID）
    ///
    /// 有值时启用持久化（消息/审计/状态通过 ConversationContext 落盘）。
    /// 无值时纯内存运行（测试场景）。
    pub conversation_id: Option<i64>,

    /// 租户 ID（多租户隔离 + memory 工具 scope）
    pub tenant_id: i64,

    /// 发起用户 ID（memory 工具按此 scope：entity_type = "user", entity_id = user_id）
    pub user_id: i64,

    /// 会话配置
    pub config: SessionConfig,

    /// 对话历史
    pub history: ConversationHistory,

    /// 预算追踪
    pub budget: Budget,

    /// 隔离 workspace 路径（由 workspace_root + conversation_id 派生）
    pub workspace: PathBuf,

    /// run 生命周期状态（HITL 挂起，演进重构步骤 4）
    pub run_status: RunStatus,

    /// 挂起中的工具调用清单（run_status == Waiting 时有值）
    pub suspended_calls: Vec<SuspendedCall>,

    /// 恢复来源的 run 快照（None = 新会话，演进重构步骤 3）
    pub restored: Option<CheckpointRestore>,
}

impl Session {
    /// 创建产品级会话（关联 DB Conversation）
    ///
    /// - 自动生成 UUID 作为运行时追踪 ID
    /// - 自动派生隔离 workspace 路径：`{workspace_root}/conv-{conversation_id}/`
    pub fn new(
        config: SessionConfig,
        conversation_id: i64,
        tenant_id: i64,
        user_id: i64,
    ) -> Self {
        let id = Uuid::new_v4().to_string();
        let workspace = derive_workspace(&config.workspace_root, conversation_id);
        let history = ConversationHistory::new(&config.system_prompt);
        let budget = Budget::new(config.max_turns, config.max_cost_usd);
        Self {
            id,
            conversation_id: Some(conversation_id),
            tenant_id,
            user_id,
            config,
            history,
            budget,
            workspace,
            run_status: RunStatus::Running,
            suspended_calls: Vec::new(),
            restored: None,
        }
    }

    /// 创建纯内存会话（测试场景，不关联 DB）
    ///
    /// - conversation_id = None
    /// - workspace 派生为临时目录：`{workspace_root}/tmp-{session_id}/`
    pub fn new_in_memory(config: SessionConfig, tenant_id: i64, user_id: i64) -> Self {
        let id = Uuid::new_v4().to_string();
        let workspace = config.workspace_root.join(format!("tmp-{id}"));
        let history = ConversationHistory::new(&config.system_prompt);
        let budget = Budget::new(config.max_turns, config.max_cost_usd);
        Self {
            id,
            conversation_id: None,
            tenant_id,
            user_id,
            config,
            history,
            budget,
            workspace,
            run_status: RunStatus::Running,
            suspended_calls: Vec::new(),
            restored: None,
        }
    }

    /// 确保隔离 workspace 目录存在（Session 创建后调用一次）
    pub async fn ensure_workspace(&self) -> anyhow::Result<()> {
        tokio::fs::create_dir_all(&self.workspace).await?;
        Ok(())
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
    /// ToolContext 携带隔离 workspace 路径和身份信息。
    pub fn tool_context(&self) -> ToolContext {
        ToolContext {
            session_id: self.id.clone(),
            conversation_id: self.conversation_id,
            tenant_id: self.tenant_id,
            user_id: self.user_id,
            workspace: self.workspace.clone(),
            turn: self.budget.turns,
        }
    }

    /// 从 DB 加载最近 N 个 turn 的历史消息并创建 Session
    ///
    /// 查询策略（两阶段）：
    /// 1. 查询所有消息，按 turn DESC + created_at ASC 排序
    /// 2. 从最新消息向前扫描，收集最近 `max_context_window` 个 distinct turn
    ///
    /// 首条 system 消息会被丢弃（后续 ContextBuilder 会注入新 system_prompt）。
    pub async fn load_from_db(
        config: SessionConfig,
        conversation_id: i64,
        tenant_id: i64,
        user_id: i64,
        db: &DatabaseConnection,
    ) -> anyhow::Result<Self> {
        // 1~4. 复用公共函数加载最近 max_context_window 个 distinct turn 的消息
        //      （两阶段查询 + 转核心 Message + 排序 + 跳过首条 system，
        //        与 store::load_checkpoint 共用同一逻辑，见 store.rs）
        let msgs = load_recent_messages(db, conversation_id, config.max_context_window).await?;

        // 5. 构造 ConversationHistory
        let mut history = ConversationHistory::default();
        history.extend(msgs);

        // 6. 创建 Session
        let id = Uuid::new_v4().to_string();
        let workspace = derive_workspace(&config.workspace_root, conversation_id);
        let budget = Budget::new(config.max_turns, config.max_cost_usd);

        Ok(Self {
            id,
            conversation_id: Some(conversation_id),
            tenant_id,
            user_id,
            config,
            history,
            budget,
            workspace,
            run_status: RunStatus::Running,
            suspended_calls: Vec::new(),
            restored: None,
        })
    }

    /// 从 checkpoint 恢复执行现场（演进重构步骤 3 + 5）
    ///
    /// - `Budget` 恢复 turns / cost_usd（崩溃后不归零）
    /// - `run_status` 按快照 status 恢复：waiting → `Waiting`，终态 → `Done`，其余 → `Running`
    /// - `suspended_calls` 从快照 `state.suspended_calls` 恢复（步骤 5 挂起恢复用）
    /// - history 替换为「首条 system + 恢复的消息窗口」（load_checkpoint 已跳过旧 system）
    pub fn restore_from_snapshot(&mut self, restore: CheckpointRestore) {
        self.budget.turns = restore.turn as usize;
        self.budget.cost_usd = restore.cost_usd;
        self.restored = Some(restore.clone());

        // 恢复 run 状态与挂起清单（快照状态驱动，对齐 agent-contract.md §5）
        self.run_status = match restore.status.as_str() {
            "waiting" => RunStatus::Waiting,
            "completed" | "budget_exhausted" => RunStatus::Done,
            _ => RunStatus::Running,
        };
        self.suspended_calls = match restore.state.as_ref() {
            Some(state) => state
                .get("suspended_calls")
                .and_then(|v| serde_json::from_value::<Vec<SuspendedCall>>(v.clone()).ok())
                .unwrap_or_default(),
            None => Vec::new(),
        };

        let mut history = ConversationHistory::default();
        if let Some(sys) = self.history.messages.first().cloned() {
            if matches!(sys.role, MessageRole::System) {
                history.messages.push(sys);
            }
        }
        history.extend(restore.messages);
        self.history = history;
    }

    /// 滑动窗口兜底：按 distinct turn 计数裁剪
    ///
    /// 保留 system（首条）+ 最近 N 个 turn 的全部消息。
    /// 仅在单次 run() 内 tool 执行后调用，不影响 DB。
    pub fn enforce_window(&mut self, max_turns: usize) {
        let msgs = &self.history.messages;
        if msgs.is_empty() {
            return;
        }

        // 1. 从尾到头遍历，用 HashSet 收集 distinct turn 值
        let mut seen_turns = HashSet::new();
        let mut keep_from = 0usize; // 第一个要保留的 index

        for (i, msg) in msgs.iter().enumerate().rev() {
            if let Some(t) = msg.turn {
                if seen_turns.len() < max_turns {
                    seen_turns.insert(t);
                    keep_from = i;
                } else if seen_turns.contains(&t) {
                    keep_from = i;
                } else {
                    // 已收集足够的 distinct turn，且遇到更早的 turn
                    break;
                }
            }
        }

        // 2. 检查首条是否为 system 消息（需要无条件保留）
        let keep_system = msgs
            .first()
            .map(|m| matches!(m.role, MessageRole::System))
            .unwrap_or(false);

        // 3. 裁剪：保留 system + keep_from.. 的消息
        if keep_system && keep_from > 0 {
            let mut new_msgs: Vec<Message> = Vec::with_capacity(1 + msgs.len() - keep_from);
            new_msgs.push(msgs[0].clone());
            new_msgs.extend_from_slice(&msgs[keep_from..]);
            self.history.messages = new_msgs;
        } else if keep_from > 0 {
            self.history.messages.drain(..keep_from);
        }
    }

    /// 替换首条 system 消息（ContextBuilder 调用）
    ///
    /// 若首条是 System → 原地替换；否则 → insert(0, Message::system(prompt))。
    pub fn set_system_prompt(&mut self, prompt: &str) {
        let first_is_system = self
            .history
            .messages
            .first()
            .map(|m| matches!(m.role, MessageRole::System))
            .unwrap_or(false);

        if first_is_system {
            self.history.messages[0] = Message::system(prompt);
        } else {
            self.history
                .messages
                .insert(0, Message::system(prompt));
        }
    }

    /// 获取最近一条 user 消息的文本内容（任务锚点来源）
    pub fn last_user_message(&self) -> &str {
        self.history
            .messages
            .iter()
            .rev()
            .find(|m| matches!(m.role, MessageRole::User))
            .and_then(|m| {
                m.content.first().and_then(|b| match b {
                    ContentBlock::Text { text } => Some(text.as_str()),
                    _ => None,
                })
            })
            .unwrap_or("")
    }
}
