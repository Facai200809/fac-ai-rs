//! 上下文组装器——ContextBuilder（纯函数，无 DB、无 async）
//!
//! 挂 **BeforeInference** 相位（ADR-002 决策 1/2）：由 LoopEngine 在
//! `run_before_inference` **之前**显式调用，每轮推理前刷新一次：
//! 1. 组装完整 system_prompt（base + 工具清单 + 冷/温记忆 + 任务锚点）
//! 2. 替换推理请求视图中的 system 消息
//!
//! 注意：滑动窗口裁剪（`trim_to_window`）已被 LLM 摘要压缩（`compactor`）替代。
//! ContextBuilder 只负责 prompt 组装，不再做任何消息裁剪。

use std::collections::HashSet;

use crate::agent::hook::InferenceRequest;
use crate::agent::session::Session;
use crate::agent::tool::ToolSpec;
use crate::shared::schema::chat::{Message, MessageRole};

use super::memory_injector::MemoryInjection;

/// 上下文组装器——BeforeInference 相位处理器（非 HookEngine 注册项，由 LoopEngine 显式调用）
///
/// 职责（每轮推理前执行一次）：
/// 1. 组装完整 system_prompt（base + 技能目录 + 工具清单 + 冷/温记忆 + 已激活技能 + 任务锚点）
/// 2. 替换推理请求视图中的 system 消息
///
/// 纯字符串组装，无 DB、无 async、无消息裁剪。
pub struct ContextBuilder {
    /// System prompt 模板（角色定义部分，原 MASTER_SYSTEM_PROMPT 精简版）
    base_prompt: String,
    /// skill catalog 段（构建时由 SkillManager 生成，静态；空 = 未启用技能）
    skill_catalog: String,
}

impl ContextBuilder {
    /// 创建组装器（由 ContextConfig 构造，见 `agent/mod.rs` 接线处）
    ///
    /// `skill_catalog`：技能目录段文本（SkillManager::catalog_section()，空串不生成段落）。
    pub fn new(base_prompt: String, skill_catalog: String) -> Self {
        Self {
            base_prompt,
            skill_catalog,
        }
    }

    /// 返回 base_prompt 的引用（供 maybe_compact 取原始模板用）
    pub fn base_prompt_str(&self) -> &str {
        &self.base_prompt
    }

    /// 对推理请求视图执行上下文组装（每轮推理前调用，LoopEngine 接线）
    ///
    /// 修改 `req.history` / `req.tools`（与 BeforeInference hook 同语义，不触碰 Session）；
    /// 任务锚点取 `session.last_user_message()`（最近一条 user 消息）。
    /// `skill_section`：已激活技能正文段（SkillManager::activated_section()，每轮刷新）。
    pub fn apply(
        &self,
        session: &Session,
        req: &mut InferenceRequest,
        memory: &MemoryInjection,
        skill_section: &str,
    ) {
        // 1. 组装 system_prompt = base_prompt + 技能目录段 + 工具清单段 + 冷记忆段 + 温记忆段
        //    + 已激活技能段 + 任务锚点段
        let mut prompt = self.build_system_prompt(
            &req.tools,
            memory.cold_section.as_deref(),
            memory.warm_section.as_deref(),
            skill_section,
            session.last_user_message(),
        );

        // 追加压缩摘要（如有）—— maybe_compact 生成摘要后存入 session，
        // 每轮由 ContextBuilder 注入 system prompt（ContextBuilder 每轮覆盖 system 消息，
        // 摘要不能写进 session.history 的 system 消息，否则下一 turn 被覆盖丢失）
        if let Some(summary) = &session.compaction_summary {
            prompt.push_str(&format!("\n\n## 之前对话的摘要\n\n{summary}"));
        }

        // 2. 替换 / 插入 req.history 首条 system 消息
        //    首条是 System → 原地替换；否则 insert(0, Message::system(prompt))
        let first_is_system = req
            .history
            .messages
            .first()
            .map(|m| matches!(m.role, MessageRole::System))
            .unwrap_or(false);
        if first_is_system {
            req.history.messages[0] = Message::system(prompt);
        } else {
            req.history.messages.insert(0, Message::system(prompt));
        }
    }

    /// 组装完整 system_prompt（按优先级顺序拼接，段落间空行分隔）
    ///
    /// 段落顺序固定：base → 技能目录 → 工具清单 → 冷记忆 → 温记忆 → 已激活技能 → 任务锚点
    /// （catalog 放工具清单前：先知道"有什么技能"，再看"有什么工具"；
    ///  激活段放记忆后、锚点前：详细指令接近推理末端，不易被中间内容淹没）
    fn build_system_prompt(
        &self,
        tools: &[ToolSpec],
        cold_section: Option<&str>,
        warm_section: Option<&str>,
        skill_section: &str,
        task_anchor: &str,
    ) -> String {
        let mut parts = vec![self.base_prompt.clone()];
        if !self.skill_catalog.is_empty() {
            parts.push(self.skill_catalog.clone());
        }
        let tool_section = build_tool_section(tools);
        if !tool_section.is_empty() {
            parts.push(tool_section);
        }
        if let Some(s) = cold_section {
            parts.push(s.to_string());
        }
        if let Some(s) = warm_section {
            parts.push(s.to_string());
        }
        if !skill_section.is_empty() {
            parts.push(skill_section.to_string());
        }
        if !task_anchor.is_empty() {
            parts.push(format!(
                "## 当前任务\n\n用户要求你完成: \"{task_anchor}\"\n始终以此为目标。"
            ));
        }
        parts.join("\n\n")
    }
}

/// 从 ToolSpec 列表生成工具清单文本（"## 可用工具" 段）
///
/// 参数描述从 JSON Schema 的 `properties` / `required` 提取；
/// 空工具列表返回空串（不生成段落）。
fn build_tool_section(tools: &[ToolSpec]) -> String {
    if tools.is_empty() {
        return String::new();
    }
    let mut parts = vec!["## 可用工具".to_string()];
    for t in tools {
        let mut block = format!("### {}\n{}", t.name, t.description);
        let required: HashSet<&str> = t
            .schema
            .get("required")
            .and_then(|v| v.as_array())
            .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect())
            .unwrap_or_default();
        let mut param_lines: Vec<String> = Vec::new();
        if let Some(props) = t.schema.get("properties").and_then(|v| v.as_object()) {
            for (name, spec) in props {
                let desc = spec
                    .get("description")
                    .and_then(|d| d.as_str())
                    .unwrap_or("");
                let mark = if required.contains(name.as_str()) { "必填" } else { "选填" };
                param_lines.push(format!("  {name} ({mark}): {desc}"));
            }
        }
        if !param_lines.is_empty() {
            block.push_str(&format!("\n参数:\n{}", param_lines.join("\n")));
        }
        parts.push(block);
    }
    parts.join("\n\n")
}
