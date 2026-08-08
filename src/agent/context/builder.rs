//! 上下文组装器——ContextBuilder + 滑动窗口裁剪（纯函数，无 DB、无 async）
//!
//! 挂 **BeforeInference** 相位（ADR-002 决策 1/2）：由 LoopEngine 在
//! `run_before_inference` **之前**显式调用，每轮推理前刷新一次：
//! 1. 组装完整 system_prompt（base + 工具清单 + 冷/温记忆 + 任务锚点）
//! 2. 替换推理请求视图中的 system 消息
//! 3. 对视图做滑动窗口裁剪（[`trim_to_window`]）
//!
//! 窗口裁剪作用于**推理请求视图**（`InferenceRequest.history`）而非 Session 历史——
//! Session 历史保持完整（checkpoint 恢复语义简单），LLM 请求严格受窗口控制。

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
/// 3. 对视图做滑动窗口裁剪（trim_to_window）
///
/// 纯字符串组装 + 视图裁剪，无 DB、无 async。
pub struct ContextBuilder {
    /// System prompt 模板（角色定义部分，原 MASTER_SYSTEM_PROMPT 精简版）
    base_prompt: String,
    /// 滑动窗口大小（热区保留的最大轮次坐标数（distinct (batch, turn)））
    max_context_window: usize,
    /// skill catalog 段（构建时由 SkillManager 生成，静态；空 = 未启用技能）
    skill_catalog: String,
}

impl ContextBuilder {
    /// 创建组装器（由 ContextConfig 构造，见 `agent/mod.rs` 接线处）
    ///
    /// `skill_catalog`：技能目录段文本（SkillManager::catalog_section()，空串不生成段落）。
    pub fn new(base_prompt: String, max_context_window: usize, skill_catalog: String) -> Self {
        Self {
            base_prompt,
            max_context_window,
            skill_catalog,
        }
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
        let prompt = self.build_system_prompt(
            &req.tools,
            memory.cold_section.as_deref(),
            memory.warm_section.as_deref(),
            skill_section,
            session.last_user_message(),
        );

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

        // 3. 窗口裁剪：trim_to_window(&mut req.history.messages, self.max_context_window)
        trim_to_window(&mut req.history.messages, self.max_context_window);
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

/// 滑动窗口裁剪（纯函数）——保留 system + 最近 max_turns 个 distinct (batch, turn) 的全部消息
///
/// 裁剪规则（从尾到头扫描，复合坐标 (batch, turn) 作为 distinct 键，ADR-006）：
/// - `turn = Some(t)` 的消息：按 (batch, turn) 收集 distinct 坐标，收集满 max_turns 后遇到新坐标停止
/// - `turn = None` 的消息：无条件保留（system 消息 / 本轮新注入的 user 输入，属于最新上下文）
/// - 首条 system 消息始终保留
///
/// `max_turns == 0` 表示不裁剪（与 `SessionConfig.max_turns = 0` 无限制的既有约定一致）。
pub(crate) fn trim_to_window(msgs: &mut Vec<Message>, max_turns: usize) {
    // 空历史 / max_turns == 0 → 直接返回（0 视为不裁剪）
    if msgs.is_empty() || max_turns == 0 {
        return;
    }

    // 1. 从尾到头扫描，收集 distinct (batch, turn) 坐标；None 消息不计数但视为"要保留"
    //    keep_from = 第一个需要保留的消息 index
    let mut seen_coords = HashSet::new();
    let mut keep_from = 0usize;
    for (i, msg) in msgs.iter().enumerate().rev() {
        match msg.turn {
            None => {
                // None 消息（system / 本轮新注入的 user 输入）无条件保留
                keep_from = i;
            }
            Some(t) => {
                let coord = (msg.batch, t);
                if seen_coords.len() < max_turns {
                    seen_coords.insert(coord);
                    keep_from = i;
                } else if seen_coords.contains(&coord) {
                    // 窗口内已含该坐标，其余消息同坐标保留
                    keep_from = i;
                } else {
                    // 已收集足够的 distinct 坐标，且遇到更早的坐标 → 停止
                    break;
                }
            }
        }
    }

    // 2. 首条是 System → 无条件保留（若 keep_from > 0，system 在窗口外需单独拼回）
    let keep_system = msgs
        .first()
        .map(|m| matches!(m.role, MessageRole::System))
        .unwrap_or(false);

    // 3. drain(..keep_from) 丢弃窗口外消息（仅内存视图，不影响 DB）
    if keep_system && keep_from > 0 {
        let mut new_msgs: Vec<Message> = Vec::with_capacity(1 + msgs.len() - keep_from);
        new_msgs.push(msgs[0].clone());
        new_msgs.extend_from_slice(&msgs[keep_from..]);
        *msgs = new_msgs;
    } else if keep_from > 0 {
        msgs.drain(..keep_from);
    }
}
