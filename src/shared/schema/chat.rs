//! 对话模块类型定义。
//!
//! 三层类型职责分离：
//! - **核心消息类型**（`ContentBlock` / `MessageRole` / `Message` / `ConversationHistory`）：
//!   agent 运行时 + gateway DTO 共用的领域模型，不依赖任何 provider 库。
//! - **工具调用类型**（`ToolResult` / `ToolCall`）：消息内容块的构造来源，同样是跨层共享的数据结构。
//! - **DB 映射 DTO**（`Conversation` / `MessageRecord` + 请求体）：持久化 + API 对外传输，
//!   在核心版本上叠加平台字段（id / tenant_id / timestamps 等）。

// selfcheck:ignore-contract
// ToolResult.suspended 为 agent 运行时内部字段（HITL 挂起信号），不暴露于 HTTP API
// （消息 wire 格式为 ContentBlock::ToolResult，不含该字段），api-contract 无需同步。

use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

// ════════════════════════════════════════════════════════════════
// 核心消息类型（agent + gateway 共用）
// ════════════════════════════════════════════════════════════════

/// 消息内容块——LLM 输出和工具结果的基本单元
///
/// 与 Claude / OpenAI 的 content block 结构对齐。variant 名经
/// `rename_all = "snake_case"` 转为 `text` / `tool_use` / `tool_result`。
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    /// 纯文本
    Text { text: String },
    /// 工具调用请求（LLM 发起）
    ToolUse {
        id: String,
        name: String,
        input: serde_json::Value,
    },
    /// 工具执行结果（回传给 LLM）
    ToolResult {
        tool_use_id: String,
        content: String,
        is_error: bool,
    },
    /// 推理内容（如 DeepSeek thinking mode 的 reasoning_content）
    ///
    /// 多轮对话中必须原样回传给 API（DeepSeek 要求），否则返回 400。
    /// 仅 Assistant 消息携带；序列化为 JSONB 时 tag = `reasoning`。
    Reasoning { reasoning: String },
    /// 产物文件块——write_file 完整成功后登记（ADR-028 决策 5）
    ///
    /// 仅用于前端展示与历史回放；构建推理上下文时**必须过滤**（ADR-028 决策 6），
    /// 不注入 LLM（provider 序列化未知块类型可能报错）。
    /// 序列化 tag = `artifact`：`{ "type": "artifact", "path": "data.json", "suffix": "json", "size": "1B" }`
    /// `suffix` / `size` 为可选字段（`#[serde(default)]`）——旧数据（仅 path）反序列化兼容。
    Artifact {
        /// workspace 相对路径（前端拼 media URL 用，ADR-028 Q3）
        path: String,
        /// 文件扩展名（去点小写，如 "json"；无扩展名为空串）
        #[serde(default)]
        suffix: String,
        /// 文件大小智能单位字符串（如 "50B" / "32K" / "64M"）
        #[serde(default)]
        size: String,
    },
    /// 用户上传文件引用块（ADR-053）
    ///
    /// 仅存储 workspace 相对路径（如 "uploads/report.md"），**不嵌入文件内容**。
    /// 用户先经 POST /upload 上传文件落盘到会话工作空间 uploads/ 目录，再把相对路径
    /// 放进消息的 file 块；构建 LLM 上下文时转成提示文本引导模型调用 read_file 读取
    /// （区别于 Artifact 块——后者是 agent 产物、不进 LLM 上下文）。
    /// 序列化 tag = `file`：`{ "type": "file", "path": "uploads/xxx.md" }`
    File {
        /// workspace 相对路径（conv-{id}/ 下，即 "uploads/xxx.md"）
        path: String,
    },
}

/// 消息角色
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MessageRole {
    System,
    User,
    Assistant,
    /// 工具结果消息（某些 provider 的专用角色）
    Tool,
}

/// 工具执行返回的结果
///
/// 由 Tool::call 返回，会被包装成 [`ContentBlock::ToolResult`] 回传给 LLM。
#[derive(Debug, Clone)]
pub struct ToolResult {
    /// 对应的 tool_use_id（让 LLM 知道这是哪个工具调用的结果）
    pub tool_use_id: String,
    /// 返回给 LLM 的文本内容
    pub content: String,
    /// 是否为错误——true 时 loop 不中断，agent 自我修正
    pub is_error: bool,
    /// 是否为挂起信号——true 时不注入 tool_result 消息，run 进入 Waiting（HITL）
    pub suspended: bool,
}

impl ToolResult {
    /// 成功结果（`is_error = false`）
    pub fn ok(tool_use_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            tool_use_id: tool_use_id.into(),
            content: content.into(),
            is_error: false,
            suspended: false,
        }
    }

    /// 可恢复错误（`is_error = true`，不中断 loop）
    pub fn error(tool_use_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            tool_use_id: tool_use_id.into(),
            content: content.into(),
            is_error: true,
            suspended: false,
        }
    }

    /// 挂起信号（`suspended = true`）——需要外部决策的工具（如 ask_user）返回
    ///
    /// 挂起结果不会注入 tool_result 消息回传 LLM（见 `agent-contract.md` §3 挂起信号）。
    pub fn suspend(tool_use_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            tool_use_id: tool_use_id.into(),
            content: content.into(),
            is_error: false,
            suspended: true,
        }
    }
}

/// 从 LLM 响应中解析出的工具调用
#[derive(Debug, Clone)]
pub struct ToolCall {
    /// 工具调用唯一标识（provider 返回，用于关联 tool_result）
    pub id: String,
    /// 工具名称
    pub name: String,
    /// LLM 生成的调用参数（JSON Value）
    pub args: serde_json::Value,
}

/// 对话消息——master loop 上下文的基本单元（agent 核心版本）
///
/// 一条消息的 `content` 可含多个 [`ContentBlock`]（如 Assistant 消息同时有文本和工具调用）。
/// gateway 用的平台版本见 [`MessageRecord`]，在核心版本上叠加 id / tenant_id 等字段。
#[derive(Debug, Clone)]
pub struct Message {
    pub role: MessageRole,
    pub content: Vec<ContentBlock>,
    /// 所属批次（从 1 起；None = 未关联批次，如 system 消息 / 旧数据）
    pub batch: Option<i32>,
    /// 所属轮次（batch 内相对轮次，从 0 递增的 loop 序号；None = 未关联轮次）
    pub turn: Option<i32>,
}

impl Message {
    /// 用户纯文本消息
    pub fn user(text: impl Into<String>) -> Self {
        Self {
            role: MessageRole::User,
            content: vec![ContentBlock::Text { text: text.into() }],
            batch: None,
            turn: None,
        }
    }

    /// 用户消息（多个内容块，如 text + file 混合；ADR-053 用户上传文件场景）
    pub fn user_content(blocks: Vec<ContentBlock>) -> Self {
        Self {
            role: MessageRole::User,
            content: blocks,
            batch: None,
            turn: None,
        }
    }

    /// 系统提示
    pub fn system(text: impl Into<String>) -> Self {
        Self {
            role: MessageRole::System,
            content: vec![ContentBlock::Text { text: text.into() }],
            batch: None,
            turn: None,
        }
    }

    /// 助手纯文本消息
    pub fn assistant_text(text: impl Into<String>) -> Self {
        Self {
            role: MessageRole::Assistant,
            content: vec![ContentBlock::Text { text: text.into() }],
            batch: None,
            turn: None,
        }
    }

    /// 助手工具调用消息（含 ToolUse blocks）
    ///
    /// 将 [`ToolCall`] 列表逐个转换为 [`ContentBlock::ToolUse`]。
    pub fn assistant_tool_use(tool_calls: Vec<ToolCall>) -> Self {
        let content = tool_calls
            .into_iter()
            .map(|tc| ContentBlock::ToolUse {
                id: tc.id,
                name: tc.name,
                input: tc.args,
            })
            .collect();
        Self {
            role: MessageRole::Assistant,
            content,
            batch: None,
            turn: None,
        }
    }

    /// 助手产物消息——role = assistant，content = [Artifact { path, suffix, size }]
    ///
    /// write_file 完整成功后由 LoopEngine 构造（ADR-028 决策 5），
    /// 仅用于前端展示与历史回放；构建推理上下文时被过滤（ADR-028 决策 6）。
    pub fn assistant_artifact(
        path: impl Into<String>,
        suffix: impl Into<String>,
        size: impl Into<String>,
    ) -> Self {
        Self {
            role: MessageRole::Assistant,
            content: vec![ContentBlock::Artifact {
                path: path.into(),
                suffix: suffix.into(),
                size: size.into(),
            }],
            batch: None,
            turn: None,
        }
    }

    /// 工具结果消息
    ///
    /// 由 [`ToolResult`] 构造一个 [`ContentBlock::ToolResult`] 块。
    pub fn tool_result(result: &ToolResult) -> Self {
        Self {
            role: MessageRole::Tool,
            content: vec![ContentBlock::ToolResult {
                tool_use_id: result.tool_use_id.clone(),
                content: result.content.clone(),
                is_error: result.is_error,
            }],
            batch: None,
            turn: None,
        }
    }

    /// 工具结果消息（自定义内容——OutputTruncator 截断后注入用）
    pub fn tool_result_with_content(tool_use_id: &str, content: String, is_error: bool) -> Self {
        Self {
            role: MessageRole::Tool,
            content: vec![ContentBlock::ToolResult {
                tool_use_id: tool_use_id.into(),
                content,
                is_error,
            }],
            batch: None,
            turn: None,
        }
    }

    /// 设置所属轮次（builder 风格）
    pub fn with_turn(mut self, turn: i32) -> Self {
        self.turn = Some(turn);
        self
    }

    /// 设置所属批次（builder 风格，与 with_turn 配套）
    pub fn with_batch(mut self, batch: i32) -> Self {
        self.batch = Some(batch);
        self
    }

    /// 批量设置坐标（builder 风格，batch + turn 一次设置）
    pub fn with_coord(mut self, batch: i32, turn: i32) -> Self {
        self.batch = Some(batch);
        self.turn = Some(turn);
        self
    }
}

/// 完整对话历史——Session 持有，每轮追加
#[derive(Debug, Clone, Default)]
pub struct ConversationHistory {
    pub messages: Vec<Message>,
}

impl ConversationHistory {
    /// 以 system prompt 初始化对话历史
    pub fn new(system_prompt: &str) -> Self {
        let mut history = Self::default();
        history.append(Message::system(system_prompt));
        history
    }

    /// 追加单条消息
    pub fn append(&mut self, msg: Message) {
        self.messages.push(msg);
    }

    /// 批量追加消息
    pub fn extend(&mut self, msgs: impl IntoIterator<Item = Message>) {
        self.messages.extend(msgs);
    }
}

// ════════════════════════════════════════════════════════════════
// DB 映射 DTO（gateway 用的平台版本）
// ════════════════════════════════════════════════════════════════

/// 会话产物条目（`chat_conversations.artifacts` jsonb 数组元素）
///
/// 字段与 artifact raw 事件 payload / [`ContentBlock::Artifact`] 对齐（ADR-028 决策 5）：
/// `path` workspace 相对路径、`suffix` 文件扩展名（去点小写）、`size` 智能单位字符串。
/// `suffix` / `size` 为可选字段（`#[serde(default)]`）——旧数据 / 兼容反序列化。
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, ToSchema)]
pub struct ConversationArtifact {
    /// workspace 相对路径（前端拼 media URL 用，ADR-028 Q3）
    pub path: String,
    /// 文件扩展名（去点小写，如 "json"；无扩展名为空串）
    #[serde(default)]
    pub suffix: String,
    /// 文件大小智能单位字符串（如 "50B" / "32K" / "64M"）
    #[serde(default)]
    pub size: String,
}

/// 会话生命周期状态
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ConversationStatus {
    Active,
    Running,
    Completed,
    Stopped,
    Error,
}

/// 对话
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct Conversation {
    pub id: crate::shared::schema::SnowflakeId,
    pub tenant_id: crate::shared::schema::SnowflakeId,
    pub user_id: crate::shared::schema::SnowflakeId,
    pub title: String,
    /// 绑定的 model_id（ADR-033 决策 5；None = 未显式绑定，走 llm_models.is_default 兜底）
    pub model_id: Option<crate::shared::schema::SnowflakeId>,
    pub system_prompt: Option<String>,
    pub status: String,
    pub max_turns: i32,
    pub max_cost_cny: f64,
    /// 会话级累计轮次（跨 batch 单调递增，语义不随 turn 归零变化，ADR-006）
    pub total_turns: i32,
    pub total_cost_cny: f64,
    /// 会话级产物索引（jsonb 数组，元素 {path, suffix, size}；默认空数组，ADR-028 决策 5 修订）
    pub artifacts: Vec<ConversationArtifact>,
    /// 绑定 agent 定义 ID（ADR-032 决策 1：每个对话绑定一次；None = 未绑定，走现状装配）
    pub agent_id: Option<crate::shared::schema::SnowflakeId>,
    pub created_at: i64,
    pub updated_at: i64,
}
// Conversation 的 From<Model> 不能直接用 model_dto! 宏：
// model 的 artifacts 是 Json（serde_json::Value），DTO 的 artifacts 是 Vec<ConversationArtifact>，
// 中间需要 serde 反序列化转换。
impl From<crate::shared::models::chat::conversation::Model> for Conversation {
    fn from(m: crate::shared::models::chat::conversation::Model) -> Self {
        Self {
            id: m.id.into(),
            tenant_id: m.tenant_id.into(),
            user_id: m.user_id.into(),
            title: m.title,
            model_id: m.model_id.map(Into::into),
            system_prompt: m.system_prompt,
            status: m.status,
            max_turns: m.max_turns,
            max_cost_cny: m.max_cost_cny,
            total_turns: m.total_turns,
            total_cost_cny: m.total_cost_cny,
            artifacts: serde_json::from_value(m.artifacts).unwrap_or_default(),
            agent_id: m.agent_id.map(Into::into),
            created_at: m.created_at,
            updated_at: m.updated_at,
        }
    }
}

/// 消息记录（平台版本——在 agent 核心版本上叠加 DB 字段）
///
/// `content` 为 `Vec<ContentBlock>`，通过 serde 序列化为 JSONB 存储。
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct MessageRecord {
    pub id: crate::shared::schema::SnowflakeId,
    pub tenant_id: crate::shared::schema::SnowflakeId,
    pub conversation_id: crate::shared::schema::SnowflakeId,
    pub role: String,
    pub content: Vec<ContentBlock>,
    pub token_count: Option<i32>,
    /// 所属批次（从 1 起；None = 未关联批次，如 system 消息 / 旧数据）
    pub batch: Option<i32>,
    /// 所属轮次（batch 内相对轮次；None = 未关联轮次）
    pub turn: Option<i32>,
    pub created_at: i64,
    pub updated_at: i64,
}

// MessageRecord 的 From<Model> 不能用 model_dto! 宏：
// model 的 content 是 Json（serde_json::Value），DTO 的 content 是 Vec<ContentBlock>，
// 中间需要 serde 反序列化转换。
impl From<crate::shared::models::chat::message::Model> for MessageRecord {
    fn from(m: crate::shared::models::chat::message::Model) -> Self {
        Self {
            id: m.id.into(),
            tenant_id: m.tenant_id.into(),
            conversation_id: m.conversation_id.into(),
            role: m.role,
            content: serde_json::from_value(m.content).unwrap_or_default(),
            token_count: m.token_count,
            batch: m.batch,
            turn: m.turn,
            created_at: m.created_at,
            updated_at: m.updated_at,
        }
    }
}

// ── API 请求 / 响应 DTO ──

/// 创建消息请求
#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateMessageRequest {
    /// 会话 ID——雪花 ID 类型：接受 string 或 number，wire 层统一按字符串传输（ADR-015）
    pub conversation_id: crate::shared::schema::SnowflakeId,
    pub role: String,
    pub content: Vec<ContentBlock>,
    pub token_count: Option<i32>,
}

/// 更新消息请求（所有字段可选，未提供的不更新）
#[derive(Debug, Deserialize, ToSchema)]
pub struct UpdateMessageRequest {
    pub role: Option<String>,
    pub content: Option<Vec<ContentBlock>>,
    pub token_count: Option<i32>,
}

/// 用户文件上传响应（POST /upload/{conversation_id}，ADR-053）
///
/// 前端得到 `path`（workspace 相对路径，如 `uploads/report.md`）后，
/// 在 POST /chat 消息的 file 块中引用该路径，AI 据此调 read_file 读取分析。
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UploadFileResponse {
    /// workspace 相对路径（前端放入消息 file 块的 path 字段）
    pub path: String,
    /// 原始文件名（清洗后 basename）
    pub filename: String,
    /// 文件大小智能单位字符串（如 "50B" / "32K" / "64M"）
    pub size: String,
}

/// 创建对话请求
///
/// 不含 `user_id`——归属用户由 JWT `AuthUser.user_id` 自动填充（ADR-016）。
#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateConversationRequest {
    pub title: String,
    /// 绑定的 model_id（ADR-033 决策 5；None = 走 is_default 兜底）——雪花 ID 类型，接受 string/number
    pub model_id: Option<crate::shared::schema::SnowflakeId>,
    pub system_prompt: Option<String>,
    /// 绑定 agent 定义 ID（ADR-032 决策 1：每个对话绑定一次；None = 未绑定，走现状装配）——雪花 ID 类型
    pub agent_id: Option<crate::shared::schema::SnowflakeId>,
}

/// 更新对话请求（所有字段可选，未提供的不更新）
#[derive(Debug, Deserialize, ToSchema)]
pub struct UpdateConversationRequest {
    pub title: Option<String>,
    /// model_id——雪花 ID 类型，接受 string/number
    pub model_id: Option<crate::shared::schema::SnowflakeId>,
    pub system_prompt: Option<String>,
}

/// 停止 run 请求（POST /chat/stop，ADR-025）
///
/// `threadId` 复用 /chat 的雪花 ID 字符串形态（ADR-015），前端无需类型转换。
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChatStopInput {
    /// 会话线程 ID（= conversation_id 十进制字符串）
    pub thread_id: String,
}

/// 停止 run 响应（幂等：无论何种分支均 200）
///
/// `status` 取值：`accepted`（已写入取消标志）/ `waiting_hint`（挂起提示走 resume）/
/// `noop`（无运行中 run，无副作用）。`message` 为明确提示文案（前端可直接展示）。
#[derive(Debug, Serialize, ToSchema)]
pub struct ChatStopResponse {
    /// 停止受理语义
    pub status: String,
    /// 明确提示文案（前端可直接展示）
    pub message: String,
}

/// POST /chat 受理响应——job 入队确认（ADR-026 纯触发语义）
///
/// POST /chat 不再升级为 SSE 流，改为返回本结构：前端据此感知「发送已受理，
/// job 已入队」，可据此做发送侧超时 / 重试；事件订阅走 GET /chat/stream。
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChatAcceptResponse {
    /// 会话 ID（雪花 ID，序列化为 string，ADR-015）
    pub conversation_id: crate::shared::schema::SnowflakeId,
    /// 入队 job ID（雪花 ID，序列化为 string，ADR-015）——前端排障 / 追踪句柄
    pub job_id: crate::shared::schema::SnowflakeId,
    /// 受理状态（恒 "accepted"，表示 job 已入队）
    pub status: String,
    /// 入队任务类型（"run" / "resume"）——前端可据此渲染发送侧反馈
    pub job_type: String,
}

/// GET /chat/stream 查询参数（ADR-026）
///
/// conversation_id 必填，不支持下空参隐式建会话——新会话由前端显式调用
/// 既有 POST /conversation/create 创建后，凭返回的 conversation_id 建立订阅。
/// 查询参数沿用项目 snake_case 风格（对齐 /message/list 的 conversation_id 过滤）。
///
/// 必须 derive `IntoParams`（而非仅 `ToSchema`）：`#[utoipa::path(params(ChatStreamQuery))]`
/// 在编译期展开为 `<ChatStreamQuery as utoipa::IntoParams>::into_params(...)`，
/// utoipa 5.5.0 不存在 `ToSchema → IntoParams` 的自动实现，缺 derive 会编译失败。
/// 同时必须显式声明 `parameter_in = Query`：`params(...)` 走纯宏路径时
/// `parameter_in` 提供者恒为 `None`（仅 utoipa-axum 提取器路径才会自动推断），
/// 缺省 `IntoParams` 默认 `ParameterIn::Path`，会导致 query 参数错误渲染为 path 参数。
#[derive(Debug, Clone, Deserialize, IntoParams, ToSchema)]
#[into_params(parameter_in = Query)]
pub struct ChatStreamQuery {
    /// 会话 ID（十进制字符串，与 ADR-015 string 序列化一致；handler 内 parse 为 i64）
    pub conversation_id: String,
}
