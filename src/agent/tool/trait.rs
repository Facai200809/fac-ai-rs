//! 工具接口定义——Tool trait + ToolContext + ToolSpec
//!
//! Tool trait 是 agent 运行时的统一工具调度接口；
//! ToolSpec 是传递给 LLM 的工具描述（不含执行逻辑）。
//! 消息领域的共享类型（ContentBlock / ToolResult / ToolCall / Message 等）
//! 已上提到 shared::schema::chat，agent 和 gateway 两头复用。

use crate::shared::schema::chat::ToolResult;

use std::path::PathBuf;

/// comment 字段名——注入 LLM 的 tool schema 中，AI 用自然语言说明本次调用意图 / 原因（ADR-045）
///
/// 该字段是平台级元数据：对内置 / 技能工具随参数忽略；对 MCP 工具在转发远端前默认剥离
/// （远端 schema 同名声明时才透传）。
///
/// 字段描述声明为「必填」，但这是**软必填（soft-required）**——只约束模型措辞，
/// 不写进 `required[]`，执行层不校验、缺失不失败（详见 [`inject_comment`]）。
pub const COMMENT_FIELD: &str = "comment";

/// comment 字段描述——注入 schema 时统一使用（ADR-045）
///
/// 「必填」为**软必填（soft-required）**：仅通过措辞要求模型填写，用于提升填写率；
/// schema 的 `required[]` **不**包含该字段，执行层也**不**因缺失而失败。
/// 后半句的反例约束用于堵住两种低信息填充：空字符串、「执行工具」这类占位表述。
const COMMENT_DESC: &str =
    "本次调用该工具的意图 / 原因（必填）。用一句话说明为什么需要这次调用、要达成什么具体目标；不要留空，也不要写“执行工具”这类空泛表述。";

/// 豁免注入 comment 的工具集合——意图已自解释，加 comment 属冗余 token（ADR-045，用户确认）。
///
/// 按具名工具匹配：内置 `finish` / `ask_user` / 技能 `activate_skill`。
/// MCP 工具注册名恒为 `mcp__{server}__{tool}`，永不命中此集。
pub const EXEMPT_COMMENT_TOOLS: [&str; 3] = ["finish", "ask_user", "activate_skill"];

/// 向工具参数 schema 幂等注入 comment 字段（ADR-045）。
///
/// - 豁免工具 / 非 object schema：不注入，原样返回。
/// - schema 已自带同名 `comment` 属性：保留其原语义，不覆盖。
/// - 其余：向 `properties.comment` 注入 `{type:"string", description: COMMENT_DESC}`，
///   **不进** `required`——描述里的「必填」是软必填，执行层不校验、缺失不失败。
///
/// `schema` 就地修改并返回；幂等（重复调用不叠加）。
pub fn inject_comment(schema: &mut serde_json::Value, tool_name: &str) {
    if EXEMPT_COMMENT_TOOLS.contains(&tool_name) {
        return;
    }
    let Some(obj) = schema.as_object_mut() else {
        return; // 非 object schema（空 {} / 数组等）不注入
    };
    // 已自带同名 comment 则保留原语义
    if obj
        .get("properties")
        .and_then(|p| p.as_object())
        .map_or(false, |props| props.contains_key(COMMENT_FIELD))
    {
        return;
    }
    let props = obj
        .entry("properties")
        .or_insert_with(|| serde_json::json!({}));
    if let Some(props) = props.as_object_mut() {
        props.insert(
            COMMENT_FIELD.to_string(),
            serde_json::json!({ "type": "string", "description": COMMENT_DESC }),
        );
    }
}

/// 工具执行时的运行时上下文
///
/// 由 LoopEngine 在调度工具时注入，工具实现可读取其中的 session、身份、workspace、轮次等信息。
///
/// 身份字段（`conversation_id` / `tenant_id` / `user_id`）由 `Session::tool_context()`
/// 构造时自动填充，工具实现者无需关心身份来源。`conversation_id` 为 `None` 时表示
/// 纯内存模式（测试场景），工具可据此判断是否跳过 DB 操作。
#[derive(Debug, Clone)]
pub struct ToolContext {
    /// 当前 session 运行时 ID（UUID）
    pub session_id: String,

    /// 关联的 Conversation ID（雪花 ID，None 表示纯内存模式）
    pub conversation_id: Option<i64>,

    /// 租户 ID（memory / DB 相关工具按此隔离）
    pub tenant_id: i64,

    /// 发起用户 ID（memory 工具按此 scope：entity_type = "user", entity_id = user_id）
    pub user_id: i64,

    /// 隔离 workspace 路径（当前 conversation 的沙箱目录）
    pub workspace: PathBuf,

    /// 批次号（ADR-006，工具审计与 hook 日志对齐用；从 1 起，0 = 尚无用户输入）
    pub batch: usize,

    /// 当前轮次号（batch 内相对轮次，用于预算追踪）
    pub turn: usize,

    /// skill 管理器引用（activate_skill 工具使用；LoopEngine dispatch 前补充）
    ///
    /// `Session::tool_context()` 默认 None（既有调用方零改动），
    /// LoopEngine 在调度工具前统一注入（plan 08 决策 D3）。
    pub skills: Option<std::sync::Arc<crate::agent::external::skill::SkillManager>>,
}

/// 统一工具接口——内置工具、MCP 工具、A2A agent 都实现此 trait
///
/// 设计要点：
/// - `read_only()` 默认 `false`（安全默认），只读工具显式覆盖为 `true`
///   以获得并行 batch 执行调度
/// - [`call`](Self::call) 返回 [`ToolResult`]，失败时设 `is_error = true` 让 agent 自我修正，
///   而非 panic 或中断 loop
#[async_trait::async_trait]
pub trait Tool: Send + Sync {
    /// 工具名称（唯一标识，LLM 用此名称发起调用）
    fn name(&self) -> &str;

    /// 工具描述（注入 LLM 的 system prompt，决定 LLM 何时调用）
    fn description(&self) -> &str;

    /// 参数 JSON Schema（LLM 据此生成调用参数）
    fn schema(&self) -> serde_json::Value;

    /// 是否只读——决定调度策略：
    /// - true  → 并行 batch 执行
    /// - false → 串行逐个执行
    fn read_only(&self) -> bool {
        false
    }

    /// 是否为终止工具——调用后 LoopEngine 应终止循环
    ///
    /// `finish`（任务完成）和 `ask_user`（请求用户输入）重写为 `true`，
    /// LoopEngine 在 dispatch 后检测到终止工具即提取结果内容并退出循环。
    /// 普通工具使用默认值 `false`。
    fn is_terminal(&self) -> bool {
        false
    }

    /// 执行工具
    ///
    /// - `args`：LLM 生成的调用参数（JSON Value）
    /// - `ctx`：执行上下文（session_id、conversation_id、tenant_id、user_id、workspace 路径等）
    ///
    /// ctx 中的身份信息让 memory 等工具能按租户/用户 scope，
    /// workspace 是按 conversation 隔离的沙箱目录。详见步骤 4。
    async fn call(&self, args: serde_json::Value, ctx: &ToolContext) -> ToolResult;
}

/// 工具规格——传递给 LLM 的工具描述（不含执行逻辑）
///
/// 由 [`ToolRegistry::tool_specs`] 生成，供 Provider 层注入 LLM 的 tools 参数。
/// [`ToolSpec`] 与 [`Tool`] trait 分离：前者只承载 name + description + schema，
/// 让 Provider 层无需接触 [`Tool`] 的执行逻辑。
#[derive(Debug, Clone)]
pub struct ToolSpec {
    /// 工具名称
    pub name: String,
    /// 工具描述
    pub description: String,
    /// 参数 JSON Schema
    pub schema: serde_json::Value,
}
