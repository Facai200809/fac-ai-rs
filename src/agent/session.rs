//! Session 管理（步骤 4）
//!
//! 管理一次完整的 agent 会话：持有对话历史、追踪预算消耗（轮次 + 成本）、
//! 提供工具执行上下文。Session 是 LoopEngine 的运行时状态容器。
//!
//! 设计要点：
//! - Session 是纯内存状态容器，不持有 DB 连接（加载链路统一走 store）
//! - conversation_id 为 Option：有值时启用持久化，无值时纯内存运行（测试场景）
//! - workspace 按 conversation 隔离：`{workspace_root}/conv-{conversation_id}/`
//! - Budget 是 Session 的内部状态，LoopEngine 通过 `is_budget_exhausted()` 查询

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::agent::store::CheckpointRestore;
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

/// `SuspendedCall` → `SuspendedCallData`（shared 层 DTO）值拷贝转换
///
/// LoopEngine 在 emit `AgentStreamEvent::Suspended` 前调用此转换，
/// 使事件携带 shared 层类型而非 agent 层类型（ARCHITECTURE.md 依赖方向红线）。
impl From<SuspendedCall> for crate::shared::schema::stream::SuspendedCallData {
    fn from(call: SuspendedCall) -> Self {
        Self {
            tool_use_id: call.tool_use_id,
            tool_name: call.tool_name,
            args: call.args,
        }
    }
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

    /// 成本上限（元，0 = 无限制）
    pub max_cost_cny: f64,

    /// 单次工具执行超时（秒）
    pub tool_timeout_secs: u64,

    /// 上下文压缩 token 阈值（超过时触发 LLM 摘要压缩），默认 400000
    pub compaction_threshold: usize,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            system_prompt: "你是一个通用任务助手。".into(),
            workspace_root: PathBuf::from("./workspace"),
            max_turns: 0, // 0 = 无限制（ADR-005 默认无限制）
            max_cost_cny: 5.0,
            tool_timeout_secs: 30,
            compaction_threshold: 400_000,
        }
    }
}

// ════════════════════════════════════════════════════════════════
// Budget（预算追踪）
// ════════════════════════════════════════════════════════════════

/// 预算追踪——批次轮次 + 成本
#[derive(Debug, Clone, Default)]
pub struct Budget {
    /// 当前批次号（从 1 起；0 = 尚无用户输入）
    pub batch: usize,
    /// 当前 batch 内已执行轮次（0 起，每次 start_batch 归零）
    pub turns: usize,
    /// 会话级累计轮次（跨 batch 单调递增，checkpoint 投影 total_turns）
    pub total_turns: usize,
    /// 已消耗成本（元，由计费落库回传；四舍五入到 4 位小数，ADR-063 精度口径）
    pub cost_cny: f64,
    /// 轮次上限（0 = 无限制）
    pub max_turns: usize,
    /// 成本上限（元，0 = 无限制）
    pub max_cost_cny: f64,
}

impl Budget {
    /// 创建预算追踪器（batch = 0, turns = 0, total_turns = 0）
    ///
    /// - `max_turns`：轮次上限，0 表示无限制（按 batch 内相对轮次生效，ADR-006）
    /// - `max_cost_cny`：成本上限（元），0 表示无限制
    pub fn new(max_turns: usize, max_cost_cny: f64) -> Self {
        Self {
            batch: 0,
            turns: 0,
            total_turns: 0,
            cost_cny: 0.0,
            max_turns,
            max_cost_cny,
        }
    }

    /// 检查是否仍在预算内（turns 按 batch 内相对值参与熔断，ADR-006）
    pub fn is_within(&self) -> bool {
        let turn_ok = self.max_turns == 0 || self.turns < self.max_turns;
        let cost_ok = self.max_cost_cny <= 0.0 || self.cost_cny < self.max_cost_cny;
        turn_ok && cost_ok
    }

    /// 累加一轮 + 成本（turns +1、total_turns +1、cost +cost）
    ///
    /// 累计结果四舍五入到 4 位小数（ADR-063 精度口径），避免浮点累加漂移。
    pub fn consume(&mut self, cost: f64) {
        self.turns += 1;
        self.total_turns += 1;
        self.cost_cny = crate::agent::store::round_cost(self.cost_cny + cost);
    }

    /// 开启新批次：batch +1，turns 归 0（total_turns 不动）
    pub fn start_batch(&mut self) {
        self.batch += 1;
        self.turns = 0;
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

    /// 上下文压缩摘要（Some = 已压缩过，由 ContextBuilder 注入 system prompt）
    ///
    /// `maybe_compact` 压缩成功后设置；`restore_from_snapshot` 清除（DB 恢复的是完整历史）。
    /// 不能直接写进 session.history 的 system 消息——ContextBuilder 每轮覆盖 system 消息，
    /// 会导致摘要在下一 turn 丢失。
    pub compaction_summary: Option<String>,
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
        let budget = Budget::new(config.max_turns, config.max_cost_cny);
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
            compaction_summary: None,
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
        let budget = Budget::new(config.max_turns, config.max_cost_cny);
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
            compaction_summary: None,
        }
    }

    /// 确保隔离 workspace 目录存在，并规范化为绝对路径（Session 创建后调用一次）
    ///
    /// canonicalize 保证 workspace 为绝对路径——避免 Deno 等外部进程在
    /// `current_dir(ws) + 相对 script_path` 时产生路径重复拼接。
    pub async fn ensure_workspace(&mut self) -> anyhow::Result<()> {
        tokio::fs::create_dir_all(&self.workspace).await?;
        self.workspace = tokio::fs::canonicalize(&self.workspace).await?;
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

    /// 开启新批次（仅用户输入触发，ADR-006 修订 2026-08-11）
    ///
    /// 委托 [`Budget::start_batch`]：batch +1、turn 归 0（total_turns 不动）。
    /// ask_user 挂起恢复不再触发 start_batch。
    pub fn start_batch(&mut self) {
        self.budget.start_batch();
    }

    /// 预算是否耗尽
    pub fn is_budget_exhausted(&self) -> bool {
        !self.budget.is_within()
    }

    /// 构造工具执行上下文（传给 `Tool::call`）
    ///
    /// ToolContext 携带隔离 workspace 路径、身份信息和 (batch, turn) 坐标。
    pub fn tool_context(&self) -> ToolContext {
        ToolContext {
            session_id: self.id.clone(),
            conversation_id: self.conversation_id,
            tenant_id: self.tenant_id,
            user_id: self.user_id,
            workspace: self.workspace.clone(),
            batch: self.budget.batch,
            turn: self.budget.turns,
            skills: None,
        }
    }

    /// 从 checkpoint 恢复执行现场（演进重构步骤 3 + 5）
    ///
    /// - `Budget` 恢复 batch / turns / total_turns / cost_cny（崩溃后不归零；
    ///   batch 的旧快照归一由 `load_checkpoint` 完成，此处直接赋值）
    /// - `run_status` 按快照 status 恢复：waiting → `Waiting`，终态 → `Done`，其余 → `Running`
    /// - `suspended_calls` 从快照 `state.suspended_calls` 恢复（步骤 5 挂起恢复用）
    /// - history 替换为「首条 system + 恢复的消息窗口」（load_checkpoint 已跳过旧 system）
    pub fn restore_from_snapshot(&mut self, restore: CheckpointRestore) {
        self.budget.batch = restore.batch as usize;
        self.budget.turns = restore.turn as usize;
        self.budget.total_turns = restore.total_turns as usize;
        self.budget.cost_cny = restore.cost_cny;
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

        // 恢复压缩摘要（ADR-052）：load_checkpoint 已返回该会话最后一条摘要（分界后历史 + 摘要，
        // 而非 DB 全量），写回 compaction_summary 供 ContextBuilder 注入 system，并在再次超阈值时
        // 作为 prior_summary 承接。从未压缩的会话 restore.summary = None，保持既有行为。
        self.compaction_summary = restore.summary.clone();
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
