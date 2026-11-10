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

use sea_orm::{
    ActiveModelTrait, ColumnTrait, Condition, DatabaseConnection, EntityTrait, ExprTrait,
    QueryFilter, QueryOrder, Set,
};

use crate::agent::{ResumeAction, ResumeDecision, ResumeMode};
use crate::shared::db::operator;
use crate::shared::models::agent::{resume_decision, run_snapshot, tool_execution};
use crate::shared::models::base;
use crate::shared::models::chat::{compaction_summary, conversation, message};
use crate::shared::models::memory::{cold, hot, warm};
use crate::shared::models::observability::ai_interaction_log;
use crate::shared::models::usage::llm_usage;
use crate::shared::schema::chat::{
    ContentBlock, ConversationArtifact, Message, MessageRole,
};
use crate::shared::schema::memory::MemoryRecord;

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
    /// 缓存的绑定 agent 定义 ID（从 conversation 记录一次性解析；None = 无 agent 绑定）
    agent_id: Option<i64>,
    /// 缓存的会话级 model_id（从 conversation 记录一次性解析；0 = 走 is_default 兜底）
    model_id: i64,
}

// ════════════════════════════════════════════════════════════════
// AI 交互日志条目（ADR-062：单表按元素分行）
// ════════════════════════════════════════════════════════════════

/// 一条 AI 交互日志条目（一次推理的一个可观测元素）
///
/// `content` 的 jsonb 形状由 [`InteractionLogEntry::entry_type`] 决定，
/// 由各便捷构造器固定，调用方不手拼 JSON。
#[derive(Debug, Clone)]
pub struct InteractionLogEntry {
    /// 消息角色：system / user / assistant / tool
    pub role: String,
    /// 元素类型：system_prompt / request_messages / reasoning / text / tool_call / tool_result / error
    pub entry_type: String,
    /// 元素内容（jsonb，不截断）
    pub content: serde_json::Value,
    /// provider 实际请求的模型名（请求侧 / 失败条目为 None）
    pub model_name: Option<String>,
}

impl InteractionLogEntry {
    /// 完整系统提示词（role=system，content = 纯文本字符串）
    pub fn system_prompt(text: &str) -> Self {
        Self {
            role: "system".into(),
            entry_type: "system_prompt".into(),
            content: serde_json::Value::String(text.to_string()),
            model_name: None,
        }
    }

    /// 请求上下文消息坐标列表（role=user，content = [{role, batch, turn}]）
    ///
    /// 消息本体在 `chat_messages` 可查，日志只存坐标引用即可还原请求视图。
    pub fn request_messages(coords: &[(MessageRole, Option<i32>, Option<i32>)]) -> Self {
        let list: Vec<serde_json::Value> = coords
            .iter()
            .map(|(role, batch, turn)| {
                serde_json::json!({
                    "role": role_to_string(role),
                    "batch": batch,
                    "turn": turn,
                })
            })
            .collect();
        Self {
            role: "user".into(),
            entry_type: "request_messages".into(),
            content: serde_json::Value::Array(list),
            model_name: None,
        }
    }

    /// 模型思考（role=assistant，content = 纯文本字符串）
    pub fn reasoning(text: &str, model_name: &str) -> Self {
        Self {
            role: "assistant".into(),
            entry_type: "reasoning".into(),
            content: serde_json::Value::String(text.to_string()),
            model_name: Some(model_name.to_string()),
        }
    }

    /// 模型正文（role=assistant，content = 纯文本字符串）
    pub fn text(text: &str, model_name: &str) -> Self {
        Self {
            role: "assistant".into(),
            entry_type: "text".into(),
            content: serde_json::Value::String(text.to_string()),
            model_name: Some(model_name.to_string()),
        }
    }

    /// 工具调用（role=assistant，content = {id, name, args}）
    pub fn tool_call(id: &str, name: &str, args: &serde_json::Value, model_name: &str) -> Self {
        Self {
            role: "assistant".into(),
            entry_type: "tool_call".into(),
            content: serde_json::json!({ "id": id, "name": name, "args": args }),
            model_name: Some(model_name.to_string()),
        }
    }

    /// 工具返回（role=tool，content = {tool_use_id, content, is_error}）
    pub fn tool_result(tool_use_id: &str, content: &str, is_error: bool) -> Self {
        Self {
            role: "tool".into(),
            entry_type: "tool_result".into(),
            content: serde_json::json!({
                "tool_use_id": tool_use_id,
                "content": content,
                "is_error": is_error,
            }),
            model_name: None,
        }
    }

    /// LLM 调用失败原因（role=assistant，content = {error}）
    pub fn error(reason: &str) -> Self {
        Self {
            role: "assistant".into(),
            entry_type: "error".into(),
            content: serde_json::json!({ "error": reason }),
            model_name: None,
        }
    }
}

// ════════════════════════════════════════════════════════════════
// Checkpoint 类型（演进重构步骤 2：事务性 checkpoint）
// ════════════════════════════════════════════════════════════════

/// 一条工具执行审计记录（checkpoint 内批量写入）
#[derive(Debug, Clone)]
pub struct ToolExecRecord {
    /// 所属批次（1 起，ADR-006）
    pub batch: i32,
    /// 所属轮次（batch 内相对）
    pub turn: i32,
    /// 工具名称
    pub tool_name: String,
    /// LLM 分配的调用 ID
    pub tool_use_id: Option<String>,
    /// 调用参数
    pub args: serde_json::Value,
    /// 结果摘要（写入前会截断到 4KB）
    pub result_summary: String,
    /// 是否错误
    pub is_error: bool,
    /// 被哪个 hook 拦截（如 "pre_tool_use"）
    pub denied_by_hook: Option<String>,
    /// 执行耗时（毫秒）
    pub duration_ms: i64,
}

/// 本轮刚生成的压缩摘要草稿（ADR-052）
///
/// 仅触发压缩的当轮 `Some`；坐标复用 `CheckpointDelta.batch/turn`（压缩点坐标）。
#[derive(Debug, Clone)]
pub struct CompactionSummaryDraft {
    pub summary: String,
}

/// 一轮 checkpoint 的写入载荷（LoopEngine 在 StepEnd 组装）
#[derive(Debug, Clone)]
pub struct CheckpointDelta {
    /// 本轮新增消息：(消息, batch, turn) 三元组；用户输入消息 batch = Some / turn = None
    pub messages: Vec<(Message, Option<i32>, Option<i32>)>,
    /// 本轮工具执行审计
    pub tool_executions: Vec<ToolExecRecord>,
    /// 本轮新增产物（{path, suffix, size}，追加到 chat_conversations.artifacts jsonb，ADR-028 决策 5 修订）
    pub artifacts: Vec<ConversationArtifact>,
    /// 会话状态：running / waiting / completed / budget_exhausted
    pub status: &'static str,
    /// 当前批次（Budget.batch）
    pub batch: i32,
    /// 当前 batch 内轮次（Budget.turns）
    pub turn: i32,
    /// 会话级累计轮次（Budget.total_turns，checkpoint 投影 conversation.total_turns）
    pub total_turns: i32,
    /// 已消耗成本（Budget.cost_cny）
    pub cost_cny: f64,
    /// 扩展状态（挂起调用清单等，演进重构步骤 4 使用）
    pub state: Option<serde_json::Value>,
    /// 本轮刚生成的压缩摘要（None = 本轮未压缩；随本事务落 chat_compaction_summaries，ADR-052）
    pub summary: Option<CompactionSummaryDraft>,
}

/// checkpoint 的对称读结果——崩溃恢复的执行现场
#[derive(Debug, Clone)]
pub struct CheckpointRestore {
    /// 恢复的会话状态
    pub status: String,
    /// 当前批次（恢复 Budget.batch；0 = 尚无输入，旧快照归一生效于 load_checkpoint）
    pub batch: i32,
    /// batch 内轮次（恢复 Budget.turns）
    pub turn: i32,
    /// 会话级累计轮次（恢复 Budget.total_turns）
    pub total_turns: i32,
    /// 恢复的成本（Budget.cost_cny）
    pub cost_cny: f64,
    /// 扩展状态（步骤 4 的挂起调用清单等）
    pub state: Option<serde_json::Value>,
    /// 最近窗口消息（时间正序，不含首条 system）
    pub messages: Vec<Message>,
    /// 该会话最后一条压缩摘要文本（None = 从未压缩；有值时含摘要点坐标收口，见 load_checkpoint）
    pub summary: Option<String>,
}

/// 一条压缩摘要记录（读取结果，附压缩点坐标供重建分界用，ADR-052）
#[derive(Debug, Clone)]
pub(crate) struct CompactionSummaryRecord {
    /// 压缩点批次
    pub batch: i32,
    /// 压缩点轮次（batch 内相对）
    pub turn: i32,
    /// 摘要文本
    pub summary: String,
}

/// 冷/温记忆查询结果（MemoryInjector 只消费此结构做格式化）
///
/// 查询下沉 store（ADR-002 决策 1）——store 是 agent 层唯一持久化通道（含读），
/// 条数策略（warm 截断）是展示层关注点，留在 MemoryInjector。
#[derive(Debug, Clone, Default)]
pub struct MemoryBundle {
    /// 冷记忆（按 confidence 降序，无数量限制）
    pub cold: Vec<MemoryRecord>,
    /// 温记忆（按 created_at 降序，已过滤过期，未截断条数）
    pub warm: Vec<MemoryRecord>,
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
            agent_id: conv.agent_id,
            model_id: conv.model_id.unwrap_or(0),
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

    /// 获取绑定的 agent 定义 ID（None = 无 agent 绑定，走现状装配）
    pub fn agent_id(&self) -> Option<i64> {
        self.agent_id
    }

    /// 获取会话级 model_id（0 = 未显式绑定，走 llm_models.is_default 兜底，ADR-033 决策 6）
    pub fn model_id(&self) -> i64 {
        self.model_id
    }

    /// 获取数据库连接（只读引用）
    ///
    /// 供装配层（MCP 首 turn 装配等）取连接查询 / 回写状态。
    pub fn db(&self) -> &DatabaseConnection {
        &self.db
    }

    /// 读取会话当前已登记产物列表（conversations.artifacts 解析为 `Vec<ConversationArtifact>`）
    ///
    /// 供 LoopEngine `run()` 启动时初始化 batch 末 workspace walker 的比对基线，
    /// 用于判定每个文件是「新增」还是「更新」（size 变化 → artifact-updated）。
    /// 会话不存在 / artifacts 为空时返回空列表（不报错，调用方按「无历史产物」处理）。
    pub async fn load_artifacts(&self) -> anyhow::Result<Vec<ConversationArtifact>> {
        Ok(conversation::Entity::find_by_id(self.conversation_id)
            .filter(conversation::Column::DeletedAt.is_null())
            .one(self.db())
            .await?
            .map(|c| serde_json::from_value(c.artifacts).unwrap_or_default())
            .unwrap_or_default())
    }

    /// 保存消息（使用缓存的 tenant_id + conversation_id）
    ///
    /// ⚠️ **网关工具 / 测试用**——运行时主路径必须走 [`checkpoint`](Self::checkpoint)
    /// 唯一写入口（`coding-rule.md` §10.1），不得在 LoopEngine 循环内直调。
    ///
    /// `batch` / `turn` 为消息坐标（ADR-006）：batch 从 1 起，turn 为 batch 内相对轮次。
    pub async fn save_msg(
        &self,
        msg: &Message,
        batch: Option<i32>,
        turn: Option<i32>,
    ) -> anyhow::Result<()> {
        let active = message::ActiveModel {
            tenant_id: Set(self.tenant_id),
            conversation_id: Set(self.conversation_id),
            role: Set(role_to_string(&msg.role)),
            content: Set(serde_json::to_value(&msg.content)?),
            token_count: Set(None),
            batch: Set(batch),
            turn: Set(turn),
            ..Default::default()
        };
        operator::insert(&self.db, active).await?;
        Ok(())
    }

    /// 保存工具执行记录
    ///
    /// ⚠️ **网关工具 / 测试用**——运行时主路径必须走 [`checkpoint`](Self::checkpoint)
    /// 唯一写入口（`coding-rule.md` §10.1），不得在 LoopEngine 循环内直调。
    /// args / result_summary 会被截断到合理长度（4KB）。
    pub async fn save_tool_execution(
        &self,
        batch: i32,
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
            batch: Set(batch),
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

    /// 保存一次 LLM 调用的 usage 计费记录（ADR-061 / ADR-063）
    ///
    /// 每次推理（一个 turn 一次调用）一行：输入/输出 token + 成本，
    /// 身份取缓存的 tenant_id / user_id（与 conversation 同源）。
    /// 价格按 ADR-063 拍照：落库时按 model_name 查 `llm_models` 取**当时**单价（元/M），
    /// 快照入行并计算 `cost_cny`（四舍五入到 4 位小数，ADR-063 精度口径）；
    /// 查不到 / 未定价 → 快照 0.0、成本 0.0。
    /// 查价失败仅 warn（快照 0.0），不阻断推理闭环——计费是旁路观测。
    ///
    /// 返回落库的人民币成本（调用方累计进 Budget）。
    pub async fn save_usage(
        &self,
        batch: i32,
        turn: i32,
        model_name: &str,
        input_tokens: i64,
        output_tokens: i64,
    ) -> anyhow::Result<f64> {
        // ADR-063 拍照：取计费时点单价（平台级 llm_models，软删过滤）
        let pricing = model_pricing_snapshot(&self.db, model_name).await;
        let (input_price, output_price) = pricing.unwrap_or((0.0, 0.0));
        let cost_cny = usage_cost_cny(input_tokens, output_tokens, input_price, output_price);

        let active = llm_usage::ActiveModel {
            tenant_id: Set(self.tenant_id),
            user_id: Set(self.user_id),
            conversation_id: Set(self.conversation_id),
            batch: Set(batch),
            turn: Set(turn),
            model_name: Set(model_name.into()),
            input_tokens: Set(input_tokens),
            output_tokens: Set(output_tokens),
            input_price: Set(input_price),
            output_price: Set(output_price),
            cost_cny: Set(cost_cny),
            ..Default::default()
        };
        operator::insert(&self.db, active).await?;
        Ok(cost_cny)
    }

    /// 保存一批 AI 交互日志（ADR-062，旁路观测）
    ///
    /// 同一 turn 的多条日志按传入顺序编号 seq（0..n），逐条独立写入：
    /// 单条失败仅 warn 继续下一条（部分丢失可接受，不阻断推理闭环）。
    pub async fn save_interaction_logs(&self, batch: i32, turn: i32, entries: &[InteractionLogEntry]) {
        for (seq, entry) in entries.iter().enumerate() {
            let active = ai_interaction_log::ActiveModel {
                tenant_id: Set(self.tenant_id),
                user_id: Set(self.user_id),
                conversation_id: Set(self.conversation_id),
                batch: Set(batch),
                turn: Set(turn),
                seq: Set(seq as i32),
                role: Set(entry.role.clone()),
                entry_type: Set(entry.entry_type.clone()),
                content: Set(entry.content.clone()),
                model_name: Set(entry.model_name.clone()),
                ..Default::default()
            };
            if let Err(e) = operator::insert(&self.db, active).await {
                tracing::warn!(
                    error = %format!("{e:#}"),
                    batch,
                    turn,
                    entry_type = %entry.entry_type,
                    "AI 交互日志落库失败（不阻断推理）"
                );
            }
        }
    }

    /// 更新对话状态（status / total_turns / total_cost_cny）
    ///
    /// ⚠️ **网关工具 / 测试用**——运行时主路径由 [`checkpoint`](Self::checkpoint)
    /// 统一更新会话状态（`coding-rule.md` §10.1），不得在 LoopEngine 循环内直调。
    ///
    /// `total_turns` 为会话级累计轮次（`Budget.total_turns`，语义保持累计，ADR-006）。
    pub async fn update_status(&self, status: &str, total_turns: i32, cost: f64) -> anyhow::Result<()> {
        let now = base::now_millis();
        conversation::Entity::update_many()
            .col_expr(conversation::Column::Status, sea_orm::sea_query::Expr::value(status))
            .col_expr(
                conversation::Column::TotalTurns,
                sea_orm::sea_query::Expr::value(total_turns),
            )
            .col_expr(
                conversation::Column::TotalCostCny,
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

    // ════════════════════════════════════════════════════════════════
    // 演进重构步骤 2：事务性 checkpoint（唯一写入口）
    // ════════════════════════════════════════════════════════════════

    /// 唯一写入口——单事务提交一轮 checkpoint（消息 + 工具审计 + run 快照 + 会话状态）
    ///
    /// 任一写失败整体回滚（数据完整性优先，见 `coding-rule.md` §10.1）。
    /// LoopEngine 在每轮 StepEnd 与 run 结束时调用，禁止散落 save_msg / update_status 直调。
    pub async fn checkpoint(&self, delta: &CheckpointDelta) -> anyhow::Result<()> {
        let tx = operator::begin(&self.db).await?;

        // 1. 消息落盘：batch 列 = delta 元组的 batch（None → NULL，旧数据 / system 消息）
        for (msg, batch, turn) in &delta.messages {
            let active = message::ActiveModel {
                tenant_id: Set(self.tenant_id),
                conversation_id: Set(self.conversation_id),
                role: Set(role_to_string(&msg.role)),
                content: Set(serde_json::to_value(&msg.content)?),
                token_count: Set(None),
                batch: Set(*batch),
                turn: Set(*turn),
                ..Default::default()
            };
            message::ActiveModel::insert(active, &tx).await?;
        }

        // 2. 工具审计落盘（同事务）：batch 列 = exec.batch
        for exec in &delta.tool_executions {
            let active = tool_execution::ActiveModel {
                tenant_id: Set(self.tenant_id),
                conversation_id: Set(self.conversation_id),
                batch: Set(exec.batch),
                turn: Set(exec.turn),
                tool_name: Set(exec.tool_name.clone()),
                tool_use_id: Set(exec.tool_use_id.clone()),
                args: Set(Some(truncate_json(&exec.args, 4096))),
                result_summary: Set(Some(truncate_str(&exec.result_summary, 4096))),
                is_error: Set(exec.is_error),
                denied_by_hook: Set(exec.denied_by_hook.clone()),
                duration_ms: Set(Some(exec.duration_ms)),
                ..Default::default()
            };
            tool_execution::ActiveModel::insert(active, &tx).await?;
        }

        // 3. run 快照 upsert（先查后更/插；每 conversation 仅一行最新快照）
        //    写入 batch / turn（batch 内相对）/ total_turns（累计，恢复现场）
        let existing = run_snapshot::Entity::find()
            .filter(run_snapshot::Column::ConversationId.eq(self.conversation_id))
            .filter(run_snapshot::Column::DeletedAt.is_null())
            .one(&tx)
            .await?;
        if let Some(model) = existing {
            let mut active: run_snapshot::ActiveModel = model.into();
            active.status = Set(delta.status.to_string());
            active.batch = Set(delta.batch);
            active.turn = Set(delta.turn);
            active.total_turns = Set(delta.total_turns);
            active.cost_cny = Set(delta.cost_cny);
            active.state = Set(delta.state.clone());
            run_snapshot::ActiveModel::update(active, &tx).await?;
        } else {
            let active = run_snapshot::ActiveModel {
                tenant_id: Set(self.tenant_id),
                conversation_id: Set(self.conversation_id),
                status: Set(delta.status.to_string()),
                batch: Set(delta.batch),
                turn: Set(delta.turn),
                total_turns: Set(delta.total_turns),
                cost_cny: Set(delta.cost_cny),
                state: Set(delta.state.clone()),
                ..Default::default()
            };
            run_snapshot::ActiveModel::insert(active, &tx).await?;
        }

        // 4. 会话状态同步：total_turns 始终写会话级累计值（delta.total_turns）
        conversation::Entity::update_many()
            .col_expr(
                conversation::Column::Status,
                sea_orm::sea_query::Expr::value(delta.status),
            )
            .col_expr(
                conversation::Column::TotalTurns,
                sea_orm::sea_query::Expr::value(delta.total_turns),
            )
            .col_expr(
                conversation::Column::TotalCostCny,
                sea_orm::sea_query::Expr::value(delta.cost_cny),
            )
            .col_expr(
                conversation::Column::UpdatedAt,
                sea_orm::sea_query::Expr::value(base::now_millis()),
            )
            .filter(conversation::Column::Id.eq(self.conversation_id))
            .exec(&tx)
            .await?;

        // 5. artifacts 追加（同事务，ADR-028 决策 5 + Q4 随 StepEnd 原子落库；合并语义 ADR-034 决策 2）
        //    仅 delta.artifacts 非空时执行：事务内 SELECT 当前 jsonb → 反序列化合并 → Set 整列。
        //    合并按 path 覆盖去重——同 path 只保留最新 {path,suffix,size}，保证产物列表对该会话唯一。
        //    并发前提：agent 对同一 conversation 串行运行（status=running 拦截），
        //    checkpoint 是该列唯一写者，SELECT→Set 不存在丢失更新。
        if !delta.artifacts.is_empty() {
            let current: Vec<ConversationArtifact> = conversation::Entity::find_by_id(self.conversation_id)
                .filter(conversation::Column::DeletedAt.is_null())
                .one(&tx)
                .await?
                .map(|c| serde_json::from_value(c.artifacts).unwrap_or_default())
                .unwrap_or_default();
            let mut merged = current;
            // ADR-034 决策 2：按 path 覆盖——delta 中已存在则替换 size（保留首次位置），未存在则追加；
            // 同一轮 delta 内同 path 多次出现时，后者覆盖前者，最终为该 path 最新值
            for artifact in &delta.artifacts {
                match merged.iter_mut().find(|x| x.path == artifact.path) {
                    Some(existing) => *existing = artifact.clone(),
                    None => merged.push(artifact.clone()),
                }
            }
            let merged_json = serde_json::to_value(&merged)?;
            conversation::Entity::update_many()
                .col_expr(
                    conversation::Column::Artifacts,
                    sea_orm::sea_query::Expr::value(merged_json),
                )
                .col_expr(
                    conversation::Column::UpdatedAt,
                    sea_orm::sea_query::Expr::value(base::now_millis()),
                )
                .filter(conversation::Column::Id.eq(self.conversation_id))
                .exec(&tx)
                .await?;
        }

        // 6. 压缩摘要落库（同事务）：当轮刚生成摘要时按 (conversation_id, batch, turn) upsert
        //    坐标复用 delta.batch / turn（触发当轮，ADR-052 决策 3）；多轮压缩分别留档，
        //    同坐标幂等更新（防重放/异常重复）。与消息落盘同事务——压缩点坐标与该轮消息强一致。
        if let Some(draft) = &delta.summary {
            let existing = compaction_summary::Entity::find()
                .filter(compaction_summary::Column::ConversationId.eq(self.conversation_id))
                .filter(compaction_summary::Column::Batch.eq(delta.batch))
                .filter(compaction_summary::Column::Turn.eq(delta.turn))
                .filter(compaction_summary::Column::DeletedAt.is_null())
                .one(&tx)
                .await?;
            if let Some(model) = existing {
                let mut active: compaction_summary::ActiveModel = model.into();
                active.summary = Set(draft.summary.clone());
                compaction_summary::ActiveModel::update(active, &tx).await?;
            } else {
                let active = compaction_summary::ActiveModel {
                    tenant_id: Set(self.tenant_id),
                    conversation_id: Set(self.conversation_id),
                    batch: Set(delta.batch),
                    turn: Set(delta.turn),
                    summary: Set(draft.summary.clone()),
                    ..Default::default()
                };
                compaction_summary::ActiveModel::insert(active, &tx).await?;
            }
        }

        tx.commit().await?;
        Ok(())
    }

    /// batch 末 workspace walker 的产物落库（单事务：产物消息 + 会话 artifacts 全量覆盖）
    ///
    /// 调用前提：walker 已在内存完成「扫描 → 与现有 artifacts 比对 → 合并」，本方法只负责
    /// 把结果原子落盘——① 逐条插入产物 assistant 消息；② 用合并后的完整产物列表**整体覆盖**
    /// `chat_conversations.artifacts` jsonb（引擎持有权威基线，避免 select-merge 竞争）。
    /// 不触碰 run_snapshot / 会话状态（status/total_turns），与既有的 checkpoint 互不干扰。
    ///
    /// 并发前提同 [`checkpoint`](Self::checkpoint)：agent 对同一 conversation 串行运行，
    /// walker 是该字段在 batch 末的唯一写者。
    #[allow(clippy::too_many_arguments)]
    pub async fn persist_artifact_batch(
        &self,
        messages: &[(Message, Option<i32>, Option<i32>)],
        artifacts: &[ConversationArtifact],
    ) -> anyhow::Result<()> {
        let tx = operator::begin(&self.db).await?;

        for (msg, batch, turn) in messages {
            let active = message::ActiveModel {
                tenant_id: Set(self.tenant_id),
                conversation_id: Set(self.conversation_id),
                role: Set(role_to_string(&msg.role)),
                content: Set(serde_json::to_value(&msg.content)?),
                token_count: Set(None),
                batch: Set(*batch),
                turn: Set(*turn),
                ..Default::default()
            };
            message::ActiveModel::insert(active, &tx).await?;
        }

        let artifacts_json = serde_json::to_value(artifacts)?;
        conversation::Entity::update_many()
            .col_expr(
                conversation::Column::Artifacts,
                sea_orm::sea_query::Expr::value(artifacts_json),
            )
            .col_expr(
                conversation::Column::UpdatedAt,
                sea_orm::sea_query::Expr::value(base::now_millis()),
            )
            .filter(conversation::Column::Id.eq(self.conversation_id))
            .exec(&tx)
            .await?;

        tx.commit().await?;
        Ok(())
    }

    /// 加载冷/温记忆（查询下沉 store——agent 层唯一持久化通道，ADR-002 决策 1）
    ///
    /// - 冷记忆：`tenant_id + entity_id + entity_type` 匹配，`deleted_at IS NULL`，
    ///   按 confidence 降序，无数量限制（冷记忆通常条数少）
    /// - 温记忆：同上匹配 + `expires_at IS NULL OR expires_at > now_millis()`，
    ///   按 created_at 降序，不在此截断条数（条数策略由 MemoryInjector 决定）
    pub async fn load_memories(
        &self,
        entity_id: i64,
        entity_type: &str,
    ) -> anyhow::Result<MemoryBundle> {
        let cold_rows = cold::Entity::find()
            .filter(cold::Column::TenantId.eq(self.tenant_id))
            .filter(cold::Column::EntityId.eq(entity_id))
            .filter(cold::Column::EntityType.eq(entity_type))
            .filter(cold::Column::DeletedAt.is_null())
            .order_by_desc(cold::Column::Confidence)
            .all(&self.db)
            .await?;
        let warm_rows = warm::Entity::find()
            .filter(warm::Column::TenantId.eq(self.tenant_id))
            .filter(warm::Column::EntityId.eq(entity_id))
            .filter(warm::Column::EntityType.eq(entity_type))
            .filter(warm::Column::DeletedAt.is_null())
            .filter(
                warm::Column::ExpiresAt
                    .is_null()
                    .or(warm::Column::ExpiresAt.gt(base::now_millis())),
            )
            .order_by_desc(warm::Column::CreatedAt)
            .all(&self.db)
            .await?;
        Ok(MemoryBundle {
            cold: cold_rows.into_iter().map(MemoryRecord::from).collect(),
            warm: warm_rows.into_iter().map(MemoryRecord::from).collect(),
        })
    }

    /// 读该会话最后一条压缩摘要（含压缩点坐标；None = 从未压缩）
    ///
    /// 按 batch / turn / id 三重降序取最新一条（多轮压缩分别留档，取坐标最大的一轮）。
    /// 供 [`load_checkpoint`](Self::load_checkpoint) 计算重建分界坐标并注入摘要文本。
    pub(crate) async fn load_last_summary(&self) -> anyhow::Result<Option<CompactionSummaryRecord>> {
        let row = compaction_summary::Entity::find()
            .filter(compaction_summary::Column::ConversationId.eq(self.conversation_id))
            .filter(compaction_summary::Column::DeletedAt.is_null())
            .order_by_desc(compaction_summary::Column::Batch)
            .order_by_desc(compaction_summary::Column::Turn)
            .order_by_desc(compaction_summary::Column::Id)
            .one(&self.db)
            .await?;
        Ok(row.map(|m| CompactionSummaryRecord {
            batch: m.batch,
            turn: m.turn,
            summary: m.summary,
        }))
    }

    /// 对称读——恢复最新 checkpoint（run 快照 + 最近窗口消息）
    ///
    /// 无快照（旧会话 / 首次运行）时返回默认执行现场（status=active、batch=0、turn=0、cost=0），
    /// 消息窗口始终加载（保证历史消息可恢复，与公共 `load_recent_messages` 语义一致）。
    ///
    /// batch 归一规则（ADR-006 兼容旧数据）：有快照时旧快照 `batch = 0` 归一为 1
    /// （旧数据视为 batch 1，后续新输入从 batch 2 起）；无快照保持 0（尚无输入，首次输入 = batch 1）。
    ///
    /// 摘要承接（ADR-052）：读最后一条压缩摘要，若有则把重建分界坐标 `(batch, turn)`
    /// 交给 `load_recent_messages` —— 只拉摘要点之后的完整轮次，摘要文本随 `CheckpointRestore.summary`
    /// 返回，供 `session.restore_from_snapshot` 写回 `Session.compaction_summary`。
    pub async fn load_checkpoint(
        &self,
        max_window_turns: usize,
    ) -> anyhow::Result<CheckpointRestore> {
        let snap = run_snapshot::Entity::find()
            .filter(run_snapshot::Column::ConversationId.eq(self.conversation_id))
            .filter(run_snapshot::Column::DeletedAt.is_null())
            .order_by_desc(run_snapshot::Column::CreatedAt)
            .one(&self.db)
            .await?;

        // 读最后一条摘要 → 计算重建分界坐标（无摘要 = None，走既有最近窗口）
        let summary_row = self.load_last_summary().await?;
        let cutoff = summary_row.as_ref().map(|r| (r.batch, r.turn));

        let messages = load_recent_messages(
            &self.db,
            self.conversation_id,
            max_window_turns,
            cutoff,
        )
        .await?;

        Ok(CheckpointRestore {
            status: snap
                .as_ref()
                .map(|s| s.status.clone())
                .unwrap_or_else(|| "active".into()),
            batch: snap.as_ref().map(|s| std::cmp::max(s.batch, 1)).unwrap_or(0),
            turn: snap.as_ref().map(|s| s.turn).unwrap_or(0),
            total_turns: snap.as_ref().map(|s| s.total_turns).unwrap_or(0),
            cost_cny: snap.as_ref().map(|s| s.cost_cny).unwrap_or(0.0),
            state: snap.and_then(|s| s.state),
            messages,
            summary: summary_row.map(|r| r.summary),
        })
    }

    // ════════════════════════════════════════════════════════════════
    // 演进重构步骤 5：挂起恢复决策（agent_resume_decisions 表）
    // ════════════════════════════════════════════════════════════════

    /// 写入恢复决策（按 tool_use_id 幂等：已存在则更新，最后一次为准）
    ///
    /// 对应 `database-contract.md` §5 决策表 + 复合索引 `(conversation_id, tool_use_id)`，
    /// 防止重复提交覆盖决策。
    pub async fn save_resume_decisions(&self, decisions: &[ResumeDecision]) -> anyhow::Result<()> {
        for d in decisions {
            let existing = resume_decision::Entity::find()
                .filter(resume_decision::Column::ConversationId.eq(self.conversation_id))
                .filter(resume_decision::Column::ToolUseId.eq(&d.tool_use_id))
                .filter(resume_decision::Column::DeletedAt.is_null())
                .one(&self.db)
                .await?;

            if let Some(model) = existing {
                let mut active: resume_decision::ActiveModel = model.into();
                active.action = Set(d.action.to_db_str().to_string());
                active.mode = Set(d.mode.to_db_str().to_string());
                active.value = Set(d.value.clone());
                resume_decision::ActiveModel::update(active, &self.db).await?;
            } else {
                let active = resume_decision::ActiveModel {
                    tenant_id: Set(self.tenant_id),
                    conversation_id: Set(self.conversation_id),
                    tool_use_id: Set(d.tool_use_id.clone()),
                    action: Set(d.action.to_db_str().to_string()),
                    mode: Set(d.mode.to_db_str().to_string()),
                    value: Set(d.value.clone()),
                    ..Default::default()
                };
                resume_decision::ActiveModel::insert(active, &self.db).await?;
            }
        }
        Ok(())
    }

    /// 读取该 conversation 全部未消费决策（时间正序）
    pub async fn load_pending_decisions(&self) -> anyhow::Result<Vec<ResumeDecision>> {
        let rows = resume_decision::Entity::find()
            .filter(resume_decision::Column::ConversationId.eq(self.conversation_id))
            .filter(resume_decision::Column::DeletedAt.is_null())
            .order_by_asc(resume_decision::Column::CreatedAt)
            .all(&self.db)
            .await?;
        Ok(rows
            .into_iter()
            .filter_map(model_to_resume_decision)
            .collect())
    }

    /// 消费决策（软删该 conversation 全部未消费决策）
    ///
    /// `run_snapshots.state` 中的 `suspended_calls` 由随后的恢复 checkpoint
    /// 统一重写（部分恢复时保留未解决调用，全部解决时清空），不在本方法内二次修改，
    /// 避免与 checkpoint 的 upsert 产生写序冲突。
    pub async fn consume_decisions(&self) -> anyhow::Result<()> {
        let rows = resume_decision::Entity::find()
            .filter(resume_decision::Column::ConversationId.eq(self.conversation_id))
            .filter(resume_decision::Column::DeletedAt.is_null())
            .all(&self.db)
            .await?;
        for row in rows {
            let active: resume_decision::ActiveModel = row.into();
            operator::soft_delete(&self.db, active).await?;
        }
        Ok(())
    }
}

/// DB 决策 Model → 核心 ResumeDecision（action/mode 解析失败时返回 None）
fn model_to_resume_decision(m: resume_decision::Model) -> Option<ResumeDecision> {
    let action = ResumeAction::from_db_str(&m.action)?;
    let mode = ResumeMode::from_db_str(&m.mode)?;
    Some(ResumeDecision {
        tool_use_id: m.tool_use_id,
        action,
        mode,
        value: m.value,
    })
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

// ── 公共消息加载（演进重构步骤 2：checkpoint 恢复复用） ──

/// 加载某 conversation 最近 `max_window_turns` 个 distinct (batch, turn) 的消息（时间正序）
///
/// 两阶段查询（checkpoint 恢复与历史加载共用的公共函数）：
/// 1. 按 batch DESC + turn DESC 收集最近 `max_window_turns` 个 distinct (batch, turn)
///    （turn 已非全局有序，必须 batch 优先排序；batch 为 NULL 的旧数据按 (None, turn) 计）
/// 2. 加载这些坐标的全部消息，按 batch ASC + turn ASC + created_at ASC + id ASC 排序
///    （id 为同毫秒决胜键：assistant 消息先于其 tool 结果落盘、id 更小，
///    保证同 created_at 的 (assistant, tool) 对严格保持 assistant 在前，
///    否则恢复序列可能出现 tool 先于其 tool_calls 声明，触发 LLM API 400
///    "Messages with role 'tool' must be a response to a preceding message with 'tool_calls'"）
/// 首条 system 消息会被丢弃（调用方会注入新的 system_prompt）。
///
/// `cutoff`：重建分界坐标（ADR-052）——
/// - `Some((sb, st))`：只拉摘要点之后的完整轮次（分界内所有轮整轮重放，不受 `max_window_turns`
///   限制），取代"最近 N 轮窗口"；避免全量重建 + 长序列同毫秒错序 400。
/// - `None`：走既有最近窗口（从未压缩会话，零行为变化）。
pub(crate) async fn load_recent_messages(
    db: &DatabaseConnection,
    conversation_id: i64,
    max_window_turns: usize,
    cutoff: Option<(i32, i32)>,
) -> anyhow::Result<Vec<Message>> {
    use std::collections::HashSet;

    // 1. 查询该 conversation 下所有未删除消息，按 batch DESC + turn DESC + created_at ASC + id ASC 排序
    //    （id 决胜键：assistant 与 tool 结果同毫秒落盘时，保证 assistant（id 更小）始终在前）
    let mut query = message::Entity::find()
        .filter(message::Column::ConversationId.eq(conversation_id))
        .filter(message::Column::DeletedAt.is_null());

    // 分界过滤（有摘要时）：batch > sb；或 batch == sb 且 turn >= st（turn 为 NULL 的旧/用户消息
    // 仅当所在 batch > sb 保留）。整轮收口落在分界内，配对数闭合，永不半途截断诱发 tool 孤儿。
    let cutoff = match cutoff {
        Some((sb, st)) => {
            query = query.filter(
                Condition::any()
                    .add(message::Column::Batch.gt(sb))
                    .add(
                        Condition::all()
                            .add(message::Column::Batch.eq(sb))
                            .add(message::Column::Turn.is_not_null())
                            .add(message::Column::Turn.gte(st)),
                    ),
            );
            Some((sb, st))
        }
        None => None,
    };

    let all_rows: Vec<message::Model> = query
        .order_by_desc(message::Column::Batch)
        .order_by_desc(message::Column::Turn)
        .order_by_asc(message::Column::CreatedAt)
        .order_by_asc(message::Column::Id)
        .all(db)
        .await?;

    // 2. 收集待恢复坐标
    let mut coords_to_include = HashSet::new();
    if cutoff.is_some() {
        // 有分界：分界内所有轮整轮重放（不再受 max_window_turns 限制）
        for row in &all_rows {
            if let Some(t) = row.turn {
                coords_to_include.insert((row.batch, t));
            }
        }
    } else {
        // 无分界：从最新消息向前扫描，收集最近 max_window_turns 个 distinct (batch, turn)
        for row in &all_rows {
            if let Some(t) = row.turn {
                let coord = (row.batch, t);
                if coords_to_include.len() < max_window_turns {
                    coords_to_include.insert(coord);
                } else if !coords_to_include.contains(&coord) {
                    // 已收集足够的 distinct 坐标，且这是一个更早的坐标，停止
                    break;
                }
            }
        }
    }
    // 窗口内已覆盖的 batch 集合 + 最新 batch：turn=None 但 batch=Some 的消息
    // （如 POST /chat 即时落盘的用户消息，ADR-048）随其 batch 一并恢复——若被坐标筛选
    // 丢弃，LoopEngine 幂等检测（user_input_in_history）将查不到已落盘消息而二次写入。
    // 最新 batch 无条件纳入：首轮（库中仅有该条用户消息、无任何 turn 坐标）也必须可见。
    let newest_batch: Option<i32> = all_rows.first().and_then(|r| r.batch);
    let mut batches_in_window: HashSet<Option<i32>> = HashSet::new();
    for (b, _t) in &coords_to_include {
        batches_in_window.insert(*b);
    }

    // 3. 筛选属于这些坐标的消息，转核心 Message，按 batch ASC + turn ASC + created_at ASC + id ASC 排序
    //    （id 决胜键见函数注释：消除同毫秒 (assistant, tool) 对的物理序不确定性）
    let mut raw: Vec<(Option<i32>, i32, i64, i64, Message)> = Vec::new();
    for row in &all_rows {
        let keep = match row.turn {
            Some(t) => coords_to_include.contains(&(row.batch, t)),
            None => {
                row.batch.is_some()
                    && (batches_in_window.contains(&row.batch) || newest_batch == row.batch)
            }
        };
        if keep {
            let msg = model_to_message(row)?;
            raw.push((row.batch, row.turn.unwrap_or(0), row.created_at, row.id, msg));
        }
    }
    raw.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
            .then_with(|| a.3.cmp(&b.3))
    });

    // 4. 跳过首条 system 消息（后续 ContextBuilder 会注入新 system_prompt）
    Ok(raw
        .into_iter()
        .map(|(_, _, _, _, m)| m)
        .skip_while(|m| matches!(m.role, MessageRole::System))
        .collect())
}

/// 将 DB 消息 Model 转换为核心 Message
pub(crate) fn model_to_message(m: &message::Model) -> anyhow::Result<Message> {
    let role = match m.role.as_str() {
        "system" => MessageRole::System,
        "user" => MessageRole::User,
        "assistant" => MessageRole::Assistant,
        "tool" => MessageRole::Tool,
        other => anyhow::bail!("未知的消息角色: {}", other),
    };
    let content: Vec<ContentBlock> = serde_json::from_value::<Vec<ContentBlock>>(m.content.clone())
        .unwrap_or_default()
        // ADR-028 决策 6：load_recent_messages 恢复路径同步过滤 Artifact 块——
        // DB 恢复的历史不含 Artifact 块，保证跨 run 推理上下文不泄漏
        .into_iter()
        .filter(|b| !matches!(b, ContentBlock::Artifact { .. }))
        .collect();
    Ok(Message {
        role,
        content,
        batch: m.batch,
        turn: m.turn,
    })
}

// ── 计费拍照辅助（ADR-063）──

/// 按模型名取计费时点单价（元/M）
///
/// 平台级 `llm_models`（软删过滤），取 `(input_price, output_price)`；
/// 查不到返回 `None`（调用方按 0.0 落快照）。查询失败仅 warn，不阻断计费落库。
async fn model_pricing_snapshot(db: &DatabaseConnection, model_name: &str) -> Option<(f64, f64)> {
    use crate::shared::models::llm::llm_model;
    let row = llm_model::Entity::find()
        .filter(llm_model::Column::ModelName.eq(model_name))
        .filter(llm_model::Column::DeletedAt.is_null())
        .one(db)
        .await;
    match row {
        Ok(Some(m)) => Some((m.input_price, m.output_price)),
        Ok(None) => None,
        Err(e) => {
            tracing::warn!(
                model = model_name,
                error = %e,
                "usage 计费拍照查价失败（快照按 0.0 落库）"
            );
            None
        }
    }
}

/// 按快照单价（元/M）计算人民币成本：`tokens/1e6 × price` 求和。
///
/// 结果四舍五入到 4 位小数（ADR-063 精度口径：人民币成本最多保留 4 位小数）。
pub(crate) fn usage_cost_cny(
    input_tokens: i64,
    output_tokens: i64,
    input_price: f64,
    output_price: f64,
) -> f64 {
    round_cost(
        (input_tokens as f64 / 1_000_000.0) * input_price
            + (output_tokens as f64 / 1_000_000.0) * output_price,
    )
}

/// 金额四舍五入到 4 位小数（ADR-063 精度口径：人民币成本唯一口径，最多保留 4 位小数）。
///
/// 供 `usage_cost_cny` 落库与 Budget 累计（`consume`）复用，保证成本口径精度一致。
pub(crate) fn round_cost(v: f64) -> f64 {
    (v * 10000.0).round() / 10000.0
}
