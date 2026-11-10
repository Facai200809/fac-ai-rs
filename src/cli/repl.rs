//! Agent 交互式验证 REPL（`mas agent repl`）
//!
//! 用于对 agent 模块做验证与测试的交互式命令行：
//! - 多轮对话 + 会话保持（纯内存 / 持久化双模式）
//! - 挂起 / 恢复流程模拟（HITL：ask_user 挂起 → 提交决策 → 恢复）
//! - 状态诊断（消息历史 / 预算 / 挂起清单 / run 快照 / 工具注册表 / provider 连通性）
//!
//! 命令表：
//! - `chat <text>` 多轮对话（挂起时自动提示恢复）
//! - `new` 新建纯内存会话；`new-persist [user_id]` 创建持久化会话；`use <conv_id>` 切换
//! - `resume <tool_use_id> [--action resume|cancel] [--mode replay|use_result] [--value <文本>]`
//! - `status` / `history [n]` / `budget` / `suspended` / `snapshot [conv_id]` / `tools` / `demo [kind]`

// selfcheck:ignore-coverage
// selfcheck:ignore-println
// 交互式 REPL：输入/输出本质是终端 IO，无可测纯逻辑；println 为 CLI 占位输出豁免
// （coding-rule.md §3），交互提示风格对齐 cli/admin.rs 先例。

use std::io::{self, Write};

use futures::StreamExt;
use rustyline::completion::{Completer, Pair};
use rustyline::error::ReadlineError;
use rustyline::highlight::Highlighter;
use rustyline::hint::Hinter;
use rustyline::validate::Validator;
use rustyline::{Context, Editor, Helper};

use crate::agent::loop_engine::LoopOutcome;
use crate::agent::repl::{AgentMode, AgentSession};
use crate::agent::{ResumeAction, ResumeDecision, ResumeMode};
use crate::shared::config::loader::AppConfig;
use crate::shared::db::{connector, operator};
use crate::shared::models::agent::run_snapshot;
use crate::shared::models::chat::conversation;
use crate::shared::models::system::user;
use crate::shared::redis::publisher;
use crate::shared::schema::agui::{AguiEnvelope, AguiEvent, AguiOutcome};
use crate::shared::schema::chat::{ContentBlock, Message, MessageRole};

use sea_orm::{ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Set};

/// 命令表：(命令名, 别名, 说明)
const COMMANDS: &[(&str, &str, &str)] = &[
    ("chat", "c", "多轮对话：chat <任务描述>"),
    ("new", "", "新建纯内存会话（不连 DB）"),
    ("new-persist", "np", "创建持久化会话：new-persist [user_id]"),
    ("use", "", "切换到已有 conversation：use <conv_id>"),
    ("convs", "", "列出最近 conversation：convs [数量]"),
    ("resume", "r", "提交决策恢复挂起：resume <tool_use_id> [--action resume|cancel] [--mode replay|use_result] [--value <文本>]"),
    ("status", "st", "当前会话状态摘要"),
    ("history", "h", "查看消息历史：history [条数]"),
    ("budget", "b", "查看预算消耗"),
    ("suspended", "s", "查看挂起调用清单"),
    ("snapshot", "", "查看 run 快照：snapshot [conv_id]"),
    ("tools", "t", "列出工具注册表"),
    ("demo", "d", "provider 连通性验证：demo [chat|tool|structured]"),
    ("help", "?", "显示帮助"),
    ("quit", "q", "退出 REPL（Ctrl-D 同）"),
];

/// REPL 会话状态
struct ReplState<'a> {
    /// 应用配置（provider / agent 参数）
    cfg: &'a AppConfig,
    /// 当前 Agent 会话（None = 尚未创建）
    session: Option<AgentSession>,
    /// DB 连接缓存（懒初始化）
    db: Option<DatabaseConnection>,
}

impl<'a> ReplState<'a> {
    fn new(cfg: &'a AppConfig) -> Self {
        Self {
            cfg,
            session: None,
            db: None,
        }
    }

    /// 懒连接数据库（convs / snapshot / new-persist / use 共用）
    async fn db(&mut self) -> anyhow::Result<&DatabaseConnection> {
        if self.db.is_none() {
            self.db = Some(connector::connect(&self.cfg.database).await?);
        }
        Ok(self.db.as_ref().expect("已初始化"))
    }
}

/// REPL 补全器 + Helper（rustyline 组合 trait）
#[derive(Default)]
struct ReplHelper;

impl Helper for ReplHelper {}
impl Highlighter for ReplHelper {}
impl Hinter for ReplHelper {
    type Hint = String;
}
impl Validator for ReplHelper {}

impl Completer for ReplHelper {
    type Candidate = Pair;

    /// 按当前输入前缀补全命令名（含别名）
    fn complete(
        &self,
        line: &str,
        pos: usize,
        _ctx: &Context<'_>,
    ) -> rustyline::Result<(usize, Vec<Pair>)> {
        let prefix = &line[..pos.min(line.len())];
        let word_start = prefix.rfind(char::is_whitespace).map(|i| i + 1).unwrap_or(0);
        let word = &prefix[word_start..];

        let candidates: Vec<Pair> = COMMANDS
            .iter()
            .filter(|(name, alias, _)| {
                name.starts_with(word) || (!alias.is_empty() && alias.starts_with(word))
            })
            .map(|(name, _, desc)| Pair {
                display: format!("{name} — {desc}"),
                replacement: name.to_string(),
            })
            .collect();
        Ok((word_start, candidates))
    }
}

/// REPL 入口：rustyline 主循环，命令分发到对应处理函数
pub fn run(cfg: &AppConfig) -> anyhow::Result<()> {
    let rt = tokio::runtime::Runtime::new()?;

    let mut rl = Editor::<ReplHelper, rustyline::history::DefaultHistory>::new()?;
    rl.set_helper(Some(ReplHelper));

    let history_path = history_path();
    if rl.load_history(&history_path).is_err() {
        // 首次运行无历史文件，忽略
    }

    println!("═══ MAS Agent REPL ═══");
    println!("交互式验证 / 测试 agent 模块；输入 help 查看命令，Ctrl-D 退出\n");

    let mut state = ReplState::new(cfg);

    loop {
        match rl.readline("mas> ") {
            Ok(line) => {
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                let _ = rl.add_history_entry(line);
                match dispatch(&rt, &mut state, line) {
                    Ok(true) => break,
                    Ok(false) => {}
                    Err(e) => println!("错误: {e:#}"),
                }
            }
            Err(ReadlineError::Interrupted) | Err(ReadlineError::Eof) => break,
            Err(e) => {
                println!("读取输入失败: {e}");
                break;
            }
        }
    }

    let _ = rl.save_history(&history_path);
    Ok(())
}

/// 命令分发：返回 true 表示退出 REPL
fn dispatch(
    rt: &tokio::runtime::Runtime,
    state: &mut ReplState,
    line: &str,
) -> anyhow::Result<bool> {
    let (cmd, args) = match line.split_once(char::is_whitespace) {
        Some((c, a)) => (c, a.trim()),
        None => (line, ""),
    };

    match cmd {
        "chat" | "c" => cmd_chat(rt, state, args).map(|_| false),
        "new" => cmd_new(rt, state).map(|_| false),
        "new-persist" | "np" => cmd_new_persist(rt, state, args).map(|_| false),
        "use" => cmd_use(rt, state, args).map(|_| false),
        "convs" => cmd_convs(rt, state, args).map(|_| false),
        "resume" | "r" => cmd_resume(rt, state, args).map(|_| false),
        "status" | "st" => cmd_status(state).map(|_| false),
        "history" | "h" => cmd_history(state, args).map(|_| false),
        "budget" | "b" => cmd_budget(state).map(|_| false),
        "suspended" | "s" => cmd_suspended(state).map(|_| false),
        "snapshot" => cmd_snapshot(rt, state, args).map(|_| false),
        "tools" | "t" => cmd_tools(state).map(|_| false),
        "demo" | "d" => cmd_demo(rt, args).map(|_| false),
        "help" | "?" => cmd_help().map(|_| false),
        "quit" | "exit" | "q" => Ok(true),
        other => {
            println!("未知命令: {other}（输入 help 查看命令表）");
            Ok(false)
        }
    }
}

// ── chat / 挂起恢复 ──

/// `chat <text>`：多轮对话；持久化模式订阅流式事件实时渲染；挂起时自动提示恢复
fn cmd_chat(
    rt: &tokio::runtime::Runtime,
    state: &mut ReplState,
    args: &str,
) -> anyhow::Result<()> {
    if args.is_empty() {
        println!("用法: chat <任务描述>");
        return Ok(());
    }
    let session = match &mut state.session {
        Some(s) => s,
        None => {
            println!("当前无会话，先执行 new / new-persist / use 创建会话");
            return Ok(());
        }
    };

    // 持久化模式：订阅 redis 流式事件实时渲染（订阅失败仅 warn，不阻断 chat）
    let renderer = match session.mode() {
        AgentMode::Persistent { conversation_id } => {
            StreamRenderer::start(rt, state.cfg, conversation_id).ok()
        }
        AgentMode::InMemory => None,
    };

    let outcome = rt.block_on(session.chat(args))?;

    // chat 结束（含挂起自动恢复）后取消订阅
    drop(renderer);

    handle_outcome(rt, session, outcome)
}

/// 展示 loop 结果；Suspended 时（持久化模式）提示输入回答并自动恢复
fn handle_outcome(
    rt: &tokio::runtime::Runtime,
    session: &mut AgentSession,
    outcome: LoopOutcome,
) -> anyhow::Result<()> {
    match outcome {
        LoopOutcome::Completed { text } => {
            println!("{text}");
            Ok(())
        }
        LoopOutcome::BudgetExhausted {
            turns,
            cost_cny,
            partial,
        } => {
            println!("（预算耗尽：{turns} 轮，¥{cost_cny:.4}）");
            if let Some(p) = partial {
                println!("（部分结果）{p}");
            }
            Ok(())
        }
        LoopOutcome::Failed {
            reason,
            turns,
            cost_cny,
            partial,
        } => {
            println!("（失败：{reason}）");
            println!("  已执行 {turns} 轮，消耗 ¥{cost_cny:.4}");
            if let Some(p) = partial {
                println!("  部分结果：{p}");
            }
            Ok(())
        }
        LoopOutcome::Suspended {
            text,
            suspended_calls,
        } => {
            println!("（挂起）{text}");
            for sc in &suspended_calls {
                println!("  - {} ({}) 参数: {}", sc.tool_name, sc.tool_use_id, sc.args);
            }
            // 恢复决策仅持久化模式支持（LoopEngine.resume 强制要求 store）
            if !matches!(session.mode(), AgentMode::Persistent { .. }) {
                println!("（纯内存模式：直接继续 chat 即可，恢复决策仅持久化模式支持）");
                return Ok(());
            }
            print!("输入回答后回车自动恢复（直接回车保持挂起）: ");
            io::stdout().flush()?;
            let answer = read_line();
            if answer.is_empty() {
                println!("（保持挂起，可用 resume 命令后续处理）");
                return Ok(());
            }
            let decisions: Vec<ResumeDecision> = suspended_calls
                .iter()
                .map(|sc| ResumeDecision {
                    tool_use_id: sc.tool_use_id.clone(),
                    action: ResumeAction::Resume,
                    mode: ResumeMode::UseResult,
                    value: Some(serde_json::Value::String(answer.clone())),
                })
                .collect();
            let out = rt.block_on(session.resume(&decisions))?;
            handle_outcome(rt, session, out)
        }
        // 协作式停止（ADR-025）：REPL 会话不装配 cancel，但 Stopped 是枚举成员——
        // 编译期穷尽匹配必须覆盖；展示语义对齐 BudgetExhausted 的部分结果模式
        LoopOutcome::Stopped { partial } => {
            println!("（已停止）");
            if let Some(p) = partial {
                println!("（部分结果）{p}");
            }
            Ok(())
        }
    }
}

// ── 会话管理 ──

/// `new`：新建纯内存会话
fn cmd_new(rt: &tokio::runtime::Runtime, state: &mut ReplState) -> anyhow::Result<()> {
    let session = rt.block_on(AgentSession::new_in_memory(state.cfg))?;
    println!(
        "✓ 已创建纯内存会话（session={}，workspace={}）",
        session.session_id(),
        session.workspace().display()
    );
    state.session = Some(session);
    Ok(())
}

/// `new-persist [user_id]`：创建持久化 conversation 并切换到该会话
fn cmd_new_persist(
    rt: &tokio::runtime::Runtime,
    state: &mut ReplState,
    args: &str,
) -> anyhow::Result<()> {
    let user_id: i64 = if args.is_empty() {
        print!("用户 ID: ");
        io::stdout().flush()?;
        let input = read_line();
        input
            .parse()
            .map_err(|_| anyhow::anyhow!("用户 ID 必须为数字"))?
    } else {
        args
            .trim()
            .parse()
            .map_err(|_| anyhow::anyhow!("用户 ID 必须为数字"))?
    };

    let db = rt.block_on(state.db())?.clone();

    // 校验用户存在（conversation 外键约束，提前给出友好报错）
    let exists = rt.block_on(user::Entity::find_by_id(user_id).one(&db))?;
    if exists.is_none() {
        anyhow::bail!("用户 {user_id} 不存在");
    }

    // 创建 conversation（tenant_id = 1，默认租户）
    let title = format!(
        "repl-{}",
        chrono::Local::now().format("%m%d-%H%M%S")
    );
    let active = conversation::ActiveModel {
        tenant_id: Set(1),
        user_id: Set(user_id),
        title: Set(title),
        model_id: Set(None),
        system_prompt: Set(None),
        status: Set("active".into()),
        max_turns: Set(state.cfg.agent.max_turns as i32),
        max_cost_cny: Set(state.cfg.agent.max_cost_cny),
        total_turns: Set(0),
        total_cost_cny: Set(0.0),
        ..Default::default()
    };
    let model = rt.block_on(operator::insert(&db, active))?;
    println!("✓ conversation 创建成功: id={}", model.id);

    // 切换到新会话
    let session = rt.block_on(AgentSession::new_persistent(state.cfg, model.id))?;
    state.session = Some(session);
    println!("已切换到持久化会话 conv-{}", model.id);
    Ok(())
}

/// `use <conv_id>`：切换到已有 conversation（持久化模式）
fn cmd_use(
    rt: &tokio::runtime::Runtime,
    state: &mut ReplState,
    args: &str,
) -> anyhow::Result<()> {
    let conv_id: i64 = args
        .trim()
        .parse()
        .map_err(|_| anyhow::anyhow!("用法: use <conversation_id>"))?;

    let db = rt.block_on(state.db())?.clone();
    let exists = rt.block_on(conversation::Entity::find_by_id(conv_id).one(&db))?;
    if exists.is_none() {
        anyhow::bail!("conversation {conv_id} 不存在");
    }

    let session = rt.block_on(AgentSession::new_persistent(state.cfg, conv_id))?;
    state.session = Some(session);
    println!("已切换到 conversation {conv_id}");
    Ok(())
}

/// `convs [n]`：列出最近 conversation（默认 10 条）
fn cmd_convs(
    rt: &tokio::runtime::Runtime,
    state: &mut ReplState,
    args: &str,
) -> anyhow::Result<()> {
    let limit: u64 = args.trim().parse().unwrap_or(10);
    let db = rt.block_on(state.db())?.clone();

    let rows = rt.block_on(
        conversation::Entity::find()
            .filter(conversation::Column::DeletedAt.is_null())
            .order_by_desc(conversation::Column::UpdatedAt)
            .limit(limit)
            .all(&db),
    )?;

    if rows.is_empty() {
        println!("（无 conversation）");
        return Ok(());
    }
    println!("{:<16} {:<12} {:<8} {:>8} {:>10}  TITLE", "ID", "STATUS", "TURNS", "COST", "UPDATED");
    for r in rows {
        println!(
            "{:<16} {:<12} {:<8} {:>8.4} {:>10}  {}",
            r.id,
            r.status,
            r.total_turns,
            r.total_cost_cny,
            fmt_ts(r.updated_at),
            truncate_display(&r.title, 40)
        );
    }
    Ok(())
}

/// `resume <tool_use_id> [--action ...] [--mode ...] [--value <文本>]`：手动提交决策恢复
fn cmd_resume(
    rt: &tokio::runtime::Runtime,
    state: &mut ReplState,
    args: &str,
) -> anyhow::Result<()> {
    let (tool_use_id, action, mode, value) = parse_resume_args(args)?;
    let session = match &mut state.session {
        Some(s) => s,
        None => {
            println!("当前无会话，先执行 new-persist / use 创建持久化会话");
            return Ok(());
        }
    };
    if !matches!(session.mode(), AgentMode::Persistent { .. }) {
        println!("resume 仅持久化模式可用（先执行 new-persist / use）");
        return Ok(());
    }

    let decisions = vec![ResumeDecision {
        tool_use_id,
        action,
        mode,
        value: value.map(serde_json::Value::String),
    }];
    let outcome = rt.block_on(session.resume(&decisions))?;
    handle_outcome(rt, session, outcome)
}

// ── 状态诊断 ──

/// `status`：当前会话摘要
fn cmd_status(state: &ReplState) -> anyhow::Result<()> {
    match &state.session {
        None => println!("（无会话，先执行 new / new-persist / use）"),
        Some(s) => {
            let mode = match s.mode() {
                AgentMode::InMemory => "纯内存",
                AgentMode::Persistent { .. } => "持久化",
            };
            println!("模式:        {mode}");
            println!("conversation: {}", s.conversation_id().map_or("-".into(), |v| v.to_string()));
            println!("session:     {}", s.session_id());
            println!("状态:        {}", run_status_str(s.run_status()));
            println!("批次/轮次:   {}/{}（累计 {} 轮）", format_batch(s.budget().batch), s.budget().turns, s.budget().total_turns);
            println!("轮次上限:    {}（batch 内）", format_turn_limit(s.budget().max_turns));
            println!("成本:        ¥{:.4} / ¥{}", s.budget().cost_cny, s.budget().max_cost_cny);
            println!("挂起调用:    {}", s.suspended_calls().len());
            println!("workspace:   {}", s.workspace().display());
        }
    }
    Ok(())
}

/// `history [n]`：最近 n 条消息（默认全部）
fn cmd_history(state: &ReplState, args: &str) -> anyhow::Result<()> {
    let n: usize = args.trim().parse().unwrap_or(usize::MAX);
    let Some(s) = &state.session else {
        println!("（无会话）");
        return Ok(());
    };
    let msgs = &s.history().messages;
    let start = msgs.len().saturating_sub(n);
    for m in &msgs[start..] {
        println!("{}", format_message(m));
    }
    Ok(())
}

/// `budget`：预算详情
fn cmd_budget(state: &ReplState) -> anyhow::Result<()> {
    let Some(s) = &state.session else {
        println!("（无会话）");
        return Ok(());
    };
    let b = s.budget();
    println!("批次:      {}（0 = 尚无输入）", format_batch(b.batch));
    println!("轮次:      {}（batch 内相对）", b.turns);
    println!("累计轮次:  {}", b.total_turns);
    println!("轮次上限:  {}（batch 内配额）", format_turn_limit(b.max_turns));
    println!("已用成本:  ¥{:.4} / ¥{}", b.cost_cny, b.max_cost_cny);
    println!("预算内:    {}", b.is_within());
    Ok(())
}

/// 批次号展示：0（尚无输入）显示「-」
fn format_batch(batch: usize) -> String {
    if batch == 0 {
        "-".to_string()
    } else {
        batch.to_string()
    }
}

/// 轮次上限展示：0 显示「无限制」，否则显示数值
fn format_turn_limit(max: usize) -> String {
    if max == 0 {
        "无限制".to_string()
    } else {
        max.to_string()
    }
}

/// `suspended`：挂起调用清单
fn cmd_suspended(state: &ReplState) -> anyhow::Result<()> {
    let Some(s) = &state.session else {
        println!("（无会话）");
        return Ok(());
    };
    let calls = s.suspended_calls();
    if calls.is_empty() {
        println!("（无挂起调用）");
        return Ok(());
    }
    for sc in calls {
        println!("- {} ({})", sc.tool_name, sc.tool_use_id);
        println!("  参数: {}", sc.args);
    }
    Ok(())
}

/// `snapshot [conv_id]`：查看 run 快照（默认当前会话 conversation）
fn cmd_snapshot(
    rt: &tokio::runtime::Runtime,
    state: &mut ReplState,
    args: &str,
) -> anyhow::Result<()> {
    let conv_id: i64 = if args.trim().is_empty() {
        match state.session.as_ref().and_then(|s| s.conversation_id()) {
            Some(v) => v,
            None => {
                println!("当前为纯内存会话，请指定: snapshot <conv_id>");
                return Ok(());
            }
        }
    } else {
        args.trim()
            .parse()
            .map_err(|_| anyhow::anyhow!("conv_id 必须为数字"))?
    };

    let db = rt.block_on(state.db())?.clone();
    let snap = rt.block_on(
        run_snapshot::Entity::find()
            .filter(run_snapshot::Column::ConversationId.eq(conv_id))
            .one(&db),
    )?;

    match snap {
        None => println!("（conversation {conv_id} 无 run 快照）"),
        Some(s) => {
            println!("conversation: {}", s.conversation_id);
            println!("status:       {}", s.status);
            println!("batch:        {}", s.batch);
            println!("turn:         {}（batch 内相对）", s.turn);
            println!("total_turns:  {}（会话累计）", s.total_turns);
            println!("cost:         ¥{:.4}", s.cost_cny);
            if let Some(st) = s.state {
                println!("state:        {st}");
            }
            println!("updated:      {}", fmt_ts(s.updated_at));
        }
    }
    Ok(())
}

/// `tools`：工具注册表清单
fn cmd_tools(state: &ReplState) -> anyhow::Result<()> {
    let Some(s) = &state.session else {
        println!("（无会话，先执行 new 创建会话后查看工具注册表）");
        return Ok(());
    };
    let entries = s.tool_entries();
    println!("{:<16} {:<8} {:<8}", "名称", "只读", "终止");
    for (name, read_only, terminal) in entries {
        println!(
            "{:<16} {:<8} {:<8}",
            name,
            if read_only { "✓" } else { "✗" },
            if terminal { "✓" } else { "✗" }
        );
    }
    Ok(())
}

/// `demo [kind]`：provider 连通性验证
fn cmd_demo(
    rt: &tokio::runtime::Runtime,
    args: &str,
) -> anyhow::Result<()> {
    let kind = if args.trim().is_empty() { "chat" } else { args.trim() };
    println!("运行 provider demo（{kind}）...");
    let ep = crate::agent::provider::endpoint_from_env();
    rt.block_on(crate::agent::provider::run_demo(&ep, kind))?;
    Ok(())
}

/// `help`：命令表
fn cmd_help() -> anyhow::Result<()> {
    println!("═══ 命令表 ═══");
    for (name, alias, desc) in COMMANDS {
        if alias.is_empty() {
            println!("  {name:<12} {desc}");
        } else {
            println!("  {name:<8}（{alias}） {desc}");
        }
    }
    println!("\n提示: 输入过程中按 Tab 补全命令；Ctrl-D 或 quit 退出。");
    Ok(())
}

// ── 流式事件渲染 ──

/// 终端 ANSI 颜色（黑窗口渲染）
const ANSI_RESET: &str = "\x1b[0m";
const ANSI_GRAY: &str = "\x1b[90m";
const ANSI_CYAN: &str = "\x1b[36m";
const ANSI_RED: &str = "\x1b[31m";

/// 流式事件 → 终端渲染文本（按 AG-UI 事件渲染；思考灰、工具青、错误红）
///
/// 纯函数（可单测）：每类事件返回一段可打印文本，空串表示静默。
pub(crate) fn render_stream_event(event: &AguiEvent) -> String {
    match event {
        AguiEvent::RunStarted { .. } => String::new(),
        // RunFinished：正常完成静默；中断（interrupt）展示等待提示
        AguiEvent::RunFinished { outcome, .. } => match outcome {
            AguiOutcome::Interrupt { interrupts } => {
                // 优先用 message（含工具名），回退到 tool_call_id
                let names: Vec<&str> = interrupts
                    .iter()
                    .map(|i| {
                        i.message
                            .as_deref()
                            .unwrap_or_else(|| i.tool_call_id.as_deref().unwrap_or("未知"))
                    })
                    .collect();
                format!(
                    "{ANSI_CYAN}⏸ {}{ANSI_RESET}\n",
                    names.join("、")
                )
            }
            AguiOutcome::Success => String::new(),
        },
        AguiEvent::RunError { message, .. } => {
            format!("{ANSI_RED}[流错误] {message}{ANSI_RESET}\n")
        }
        AguiEvent::TextMessageStart { .. } => String::new(),
        AguiEvent::TextMessageContent { delta, .. } => delta.clone(),
        AguiEvent::TextMessageEnd { .. } => "\n".into(),
        AguiEvent::ReasoningMessageStart { .. } => format!("\n{ANSI_GRAY}[思考] "),
        AguiEvent::ReasoningMessageContent { delta, .. } => {
            format!("{ANSI_GRAY}{delta}{ANSI_RESET}")
        }
        AguiEvent::ReasoningMessageEnd { .. } => format!("{ANSI_RESET}\n"),
        AguiEvent::ToolCallStart {
            tool_call_name, ..
        } => format!("\n{ANSI_CYAN}[工具] {tool_call_name}{ANSI_RESET} "),
        AguiEvent::ToolCallArgs { delta, .. } => format!("{ANSI_CYAN}{delta}{ANSI_RESET}"),
        AguiEvent::ToolCallEnd { .. } => "\n".into(),
        // RAW 事件（产物事件）——REPL 终端不渲染，前端自行解析
        AguiEvent::Raw { .. } => String::new(),

        // P2-02: TOOL_CALL_RESULT——工具执行结果摘要
        AguiEvent::ToolCallResult { content, .. } => {
            let preview: String = content.chars().take(100).collect();
            let suffix = if content.chars().count() > 100 { "..." } else { "" };
            format!("{ANSI_GRAY}  → {preview}{suffix}{ANSI_RESET}\n")
        }

        // P2-04: MESSAGES_SNAPSHOT——历史快照不在终端渲染
        AguiEvent::MessagesSnapshot { .. } => String::new(),

        // P2-03: STATE_SNAPSHOT / STATE_DELTA——状态同步不在终端渲染
        AguiEvent::StateSnapshot { .. } => String::new(),
        AguiEvent::StateDelta { .. } => String::new(),
    }
}

/// 流式事件订阅渲染器——订阅 redis pub/sub channel，后台任务实时渲染到终端
///
/// drop 时自动取消订阅（abort 后台任务）。
struct StreamRenderer {
    task: Option<tokio::task::JoinHandle<()>>,
}

impl StreamRenderer {
    /// 订阅 `agent:stream:{conversation_id}` 并启动后台渲染任务
    ///
    /// 等待订阅建立（5s 超时）；连接/订阅失败仅 warn，不阻断 chat。
    fn start(
        rt: &tokio::runtime::Runtime,
        cfg: &AppConfig,
        conversation_id: i64,
    ) -> anyhow::Result<Self> {
        let client = redis::Client::open(cfg.redis.url())?;
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel::<anyhow::Result<()>>();
        let channel = publisher::stream_channel(conversation_id);

        let task = rt.spawn(async move {
            let mut pubsub = match client.get_async_pubsub().await {
                Ok(p) => p,
                Err(e) => {
                    let _ = ready_tx.send(Err(anyhow::anyhow!("连接失败: {e}")));
                    return;
                }
            };
            if let Err(e) = pubsub.subscribe(&channel).await {
                let _ = ready_tx.send(Err(anyhow::anyhow!("订阅失败: {e}")));
                return;
            }
            let _ = ready_tx.send(Ok(()));

            // 消费循环：收到事件 → 反序列化 → 渲染到终端
            let mut stream = pubsub.on_message();
            while let Some(msg) = stream.next().await {
                let payload: String = match msg.get_payload() {
                    Ok(p) => p,
                    Err(e) => {
                        tracing::warn!(error = %e, "流式事件载荷读取失败");
                        continue;
                    }
                };
                let envelope: AguiEnvelope = match serde_json::from_str(&payload) {
                    Ok(e) => e,
                    Err(e) => {
                        tracing::warn!(error = %e, "流式事件解析失败");
                        continue;
                    }
                };
                let text = render_stream_event(&envelope.event);
                if !text.is_empty() {
                    print!("{text}");
                    let _ = io::stdout().flush();
                }
            }
        });

        // 等待订阅建立（超时则本次 chat 无流式渲染，不阻断推理）
        match rt.block_on(async {
            tokio::time::timeout(std::time::Duration::from_secs(5), ready_rx).await
        }) {
            Ok(Ok(Ok(()))) => {}
            Ok(Ok(Err(e))) => tracing::warn!(error = %e, "流式渲染订阅失败，本次 chat 无流式输出"),
            _ => tracing::warn!("流式渲染订阅建立超时，本次 chat 无流式输出"),
        }

        Ok(Self { task: Some(task) })
    }
}

impl Drop for StreamRenderer {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

// ── 辅助工具函数 ──

/// 读取一行输入（trim 后返回，空行返回空字符串）
fn read_line() -> String {
    let mut input = String::new();
    io::stdin()
        .read_line(&mut input)
        .expect("读取输入失败");
    input.trim().to_string()
}

/// 解析 `resume` 命令参数：tool_use_id + 可选 flags
fn parse_resume_args(
    s: &str,
) -> anyhow::Result<(String, ResumeAction, ResumeMode, Option<String>)> {
    let mut tokens = s.split_whitespace();
    let tool_use_id = tokens
        .next()
        .ok_or_else(|| {
            anyhow::anyhow!(
                "用法: resume <tool_use_id> [--action resume|cancel] [--mode replay|use_result] [--value <文本>]"
            )
        })?
        .to_string();

    let mut action = ResumeAction::Resume;
    let mut mode = ResumeMode::UseResult;
    let mut value: Option<String> = None;

    while let Some(tok) = tokens.next() {
        match tok {
            "--action" => {
                let v = tokens
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("--action 缺少值"))?;
                action = parse_action(v)?;
            }
            "--mode" => {
                let v = tokens
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("--mode 缺少值"))?;
                mode = parse_mode(v)?;
            }
            "--value" => {
                // --value 后剩余所有 token 作为决策文本（--value 必须为最后一个参数）
                value = Some(tokens.collect::<Vec<_>>().join(" "));
                break;
            }
            other => anyhow::bail!("未知参数: {other}"),
        }
    }
    Ok((tool_use_id, action, mode, value))
}

/// 解析 --action 参数（复用 cli/agent.rs 的解析）
fn parse_action(s: &str) -> anyhow::Result<ResumeAction> {
    crate::cli::agent::parse_action(s)
}

/// 解析 --mode 参数（复用 cli/agent.rs 的解析）
fn parse_mode(s: &str) -> anyhow::Result<ResumeMode> {
    crate::cli::agent::parse_mode(s)
}

/// RunStatus → 展示字符串
fn run_status_str(status: crate::agent::session::RunStatus) -> &'static str {
    match status {
        crate::agent::session::RunStatus::Running => "running",
        crate::agent::session::RunStatus::Waiting => "waiting",
        crate::agent::session::RunStatus::Done => "done",
    }
}

/// 消息格式化：`[turn] role 内容块摘要`
fn format_message(m: &Message) -> String {
    let role = match m.role {
        MessageRole::System => "system",
        MessageRole::User => "user",
        MessageRole::Assistant => "assistant",
        MessageRole::Tool => "tool",
    };
    let body: Vec<String> = m
        .content
        .iter()
        .map(|b| match b {
            ContentBlock::Text { text } => text.clone(),
            ContentBlock::ToolUse { id, name, input } => format!("→ {name} ({id}) {input}"),
            ContentBlock::ToolResult {
                tool_use_id,
                content,
                is_error,
            } => format!(
                "← {tool_use_id} {}{}",
                if *is_error { "[err] " } else { "" },
                content
            ),
            // 推理内容不在 history 命令中显示（流式输出已展示）
            ContentBlock::Reasoning { .. } => String::new(),
            // 产物文件块——REPL history 命令可见（保留展示，ADR-028 决策 6 只过滤推理上下文）
            ContentBlock::Artifact { path, .. } => format!("[artifact] {path}"),
            // 用户上传文件引用块（ADR-053）
            ContentBlock::File { path } => format!("[file] {path}"),
        })
        .collect();
    format!("[{:>4}] {:<10} {}", m.turn.unwrap_or(-1), role, body.join(" | "))
}

/// 毫秒时间戳 → `MM-DD HH:MM`（不可解析时返回 "-"）
fn fmt_ts(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|dt| dt.format("%m-%d %H:%M").to_string())
        .unwrap_or_else(|| "-".into())
}

/// 截断展示字符串（超过长度加省略号）
fn truncate_display(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let head: String = s.chars().take(max).collect();
    format!("{head}…")
}

/// 历史文件路径：`~/.fac-repl-history`（无 HOME 时退回当前目录）
fn history_path() -> std::path::PathBuf {
    std::env::var("HOME")
        .map(|h| std::path::Path::new(&h).join(".fac-repl-history"))
        .unwrap_or_else(|_| std::path::PathBuf::from(".fac-repl-history"))
}
