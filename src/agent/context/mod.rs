//! Agent 上下文管理子模块（plan 03，依据 ADR-002 重构）
//!
//! 上下文全生命周期管理组件，作为运行时挂点体系接入 LoopEngine：
//! - [`builder::ContextBuilder`]：挂 **BeforeInference** 相位——组装 system_prompt
//!   （base + 工具清单 + 冷/温记忆 + 任务锚点）
//! - [`compactor::ContextCompactor`]：挂 **StepEnd** 相位——token 预估超阈值时
//!   调 LLM 摘要压缩整个历史（替代旧的滑动窗口裁剪，消除 tool_call/tool_result 配对断裂）
//! - [`memory_injector::MemoryInjector`]：ContextBuilder 的下游——只负责把 store
//!   查询出的记忆记录格式化为 prompt 段落（无 DB、无 async）
//! - [`truncator::OutputTruncator`]：挂 **StepEnd / checkpoint 组装期**——工具输出
//!   超阈值时截断 + 落盘 + 相对路径占位符
//!
//! 写路径红线（coding-rule §10.1）：截断产物只存在于内存消息中，
//! 一切持久化仍经 `store.checkpoint()` 唯一写入口。
//!
//! 依赖方向：agent → shared 单向；本子模块属 agent 层，可依赖 store / hook / provider / tool。

pub mod builder;
pub mod compactor;
pub mod memory_injector;
pub mod truncator;

/// 上下文管理统一配置（由 AgentConfig 组装，见 `agent/mod.rs` 接线处）
///
/// 聚合上下文管理参数为单一结构体，避免 `LoopEngine::new` 参数膨胀；
/// 后续新增上下文参数只改本结构体。
#[derive(Debug, Clone)]
pub struct ContextConfig {
    /// System prompt 模板（角色定义部分，不包含工具清单——清单由 ContextBuilder 动态生成）
    pub base_prompt: String,
    /// 上下文压缩 token 阈值（超过时触发 LLM 摘要压缩，默认 400K）
    pub compaction_threshold: usize,
    /// 温记忆最大注入条数，默认 10
    pub max_warm_records: usize,
    /// 单次工具输出最大字节数，超出截断 + 落盘，默认 51200（50KB）
    pub tool_output_max_bytes: usize,
    /// skill 管理器（None = 未启用技能，plan 08 决策 D5；LoopEngine 签名不变）
    pub skills: Option<std::sync::Arc<crate::agent::external::skill::SkillManager>>,
}

impl Default for ContextConfig {
    fn default() -> Self {
        Self {
            base_prompt: "你是一个通用任务助手。".into(),
            compaction_threshold: compactor::DEFAULT_COMPACTION_THRESHOLD,
            max_warm_records: 10,
            tool_output_max_bytes: 51200,
            skills: None,
        }
    }
}
