//! 产物流跟踪状态机——ArtifactProcessor。
//!
//! ⚠️ [DEPRECATED（ADR-028，2026-08-16）]：三段式产物事件机制已被 ADR-028 取代——
//! 产物改走 media 路径 + 单发 artifact-file-written 事件。本模块与旁路**保留不删**
//! （可回退），但 agent 启动时不再装配（agent/mod.rs / repl.rs 直连 RedisStreamSink）。
//! `agent_artifact_rules` 表数据同样保留，不再消费。
//!
//! 旁路消费者，在独立 tokio task 内串行运行。接收每个 [`AgentStreamEvent`]，
//! 按 DSL 规则匹配工具调用流，产出 [`AgentStreamEvent::Custom`] 事件列表。
//!
//! 状态机：
//! ```text
//! TrackState:
//!   Pending  — tool_name 命中，等待 args 积累到阈值后校验
//!   Active   — args 匹配成功，已发 start，后续 delta 提取 stream_field
//! ```
//!
//! 事件流转：
//! - `ToolStart` → tool_name 命中规则 → 进入 Pending 状态
//! - `ToolDelta`（Pending）→ buffer 累积到阈值 → 校验 args → 匹配成功则 Active + 发 start
//! - `ToolDelta`（Active）→ 提取 stream_field 增量 → 发 content
//! - `ToolEnd`（Active）→ 解压完整 args → 发 end → 移出 tracker
//! - `ToolEnd`（Pending）→ 放弃，移出 tracker
//! - `StreamEnd` / `StreamError` → 清空 tracker

// 本模块整体标记废弃（ADR-028），模块内部自引用豁免编译告警
#![allow(deprecated)]


use std::collections::HashMap;

use uuid::Uuid;

use crate::agent::provider::json_extractor::JsonFieldExtractor;
use crate::shared::schema::artifact::ArtifactRule;
use crate::shared::schema::stream::AgentStreamEvent;

/// delta 积累阈值——累积 20 次 delta 后才尝试解析 args 字段
const DELTA_THRESHOLD: usize = 20;

// ── 编译后的规则 ──

/// 编译后的单条规则（从 [`ArtifactRule`] 编译，剥离 serde 层）
struct CompiledRule {
    /// args 键值精确匹配对（空 Vec 表示仅凭 tool_name 匹配）
    match_args: Vec<(String, String)>,
    /// 自定义事件 type 前缀（如 "artifact-class-plan"）
    event_prefix: String,
    /// 流式输出字段名（如 "content"）；为空则只输出 start + end
    stream_field: Option<String>,
}

/// 规则索引——从 tool_name 快速查找候选规则
struct RuleIndex {
    /// tool_name → 该 tool_name 下的规则列表
    by_tool_name: HashMap<String, Vec<CompiledRule>>,
}

impl RuleIndex {
    fn build(rules: Vec<ArtifactRule>) -> Self {
        let mut by_tool_name: HashMap<String, Vec<CompiledRule>> = HashMap::new();
        for r in rules {
            let compiled = CompiledRule {
                match_args: r
                    .match_
                    .args
                    .into_iter()
                    .filter_map(|(k, v)| v.as_str().map(|s| (k, s.to_string())))
                    .collect(),
                event_prefix: r.output.event_prefix,
                stream_field: r.output.stream_field.filter(|s| !s.is_empty()),
            };
            by_tool_name
                .entry(r.match_.tool_name)
                .or_default()
                .push(compiled);
        }
        Self { by_tool_name }
    }

    /// 按 tool_name 查找候选规则
    fn get(&self, tool_name: &str) -> Option<&[CompiledRule]> {
        self.by_tool_name.get(tool_name).map(|v| v.as_slice())
    }
}

// ── 跟踪状态 ──

/// 跟踪状态
#[derive(Clone, Copy, PartialEq)]
enum TrackState {
    /// tool_name 命中，等待 args 积累到阈值后校验
    Pending,
    /// args 匹配成功，已发 start，后续 delta 提取 stream_field
    Active,
    /// 阈值到达后规则不匹配，放弃跟踪（后续 delta / end 忽略）
    Abandoned,
}

/// 跟踪上下文——一个工具调用的产物跟踪会话
struct TrackContext {
    state: TrackState,
    /// 工具名称（on_tool_start 时保存，后续 delta / end 查找规则用）
    tool_name: String,
    /// 匹配的规则在候选列表中的索引
    rule_index: usize,
    /// 独立产物 ID（UUID，不复用 tool_call_id）
    artifact_id: String,
    /// 累积的 args JSON 片段
    buffer: String,
    /// 上一次 stream_field 的字符数（用于增量做差，字符级安全）
    last_stream_char_count: usize,
    /// delta 计数（Pending 状态下积累）
    delta_count: usize,
}

// ── ArtifactProcessor ──

/// 产物流跟踪处理器
///
/// ⚠️ [DEPRECATED（ADR-028）]：三段式产物事件机制已废弃，代码保留供回退，agent 启动时不再装配。
///
/// 纯状态机，`process` 接收事件返回需回注的 Custom 事件列表。
/// 在 ArtifactSink 的独立消费 task 内串行调用，无需锁。
#[deprecated = "ADR-028 已废弃三段式产物事件机制，代码保留供回退"]
pub struct ArtifactProcessor {
    rules: RuleIndex,
    tracker: HashMap<String, TrackContext>,
}

impl ArtifactProcessor {
    /// 从 DSL 规则列表构造处理器（编译规则为 RuleIndex）
    pub fn new(rules: Vec<ArtifactRule>) -> Self {
        Self {
            rules: RuleIndex::build(rules),
            tracker: HashMap::new(),
        }
    }

    /// 处理一个事件，返回需要回注的 Custom 事件列表
    pub fn process(&mut self, event: &AgentStreamEvent) -> Vec<AgentStreamEvent> {
        match event {
            AgentStreamEvent::ToolStart {
                message_id,
                tool_name,
            } => self.on_tool_start(message_id, tool_name),
            AgentStreamEvent::ToolDelta { message_id, delta } => {
                self.on_tool_delta(message_id, delta)
            }
            AgentStreamEvent::ToolEnd { message_id } => self.on_tool_end(message_id),
            AgentStreamEvent::StreamEnd { .. } | AgentStreamEvent::StreamError { .. } => {
                self.tracker.clear();
                vec![]
            }
            _ => vec![],
        }
    }

    fn on_tool_start(&mut self, message_id: &str, tool_name: &str) -> Vec<AgentStreamEvent> {
        if self.rules.get(tool_name).is_some() {
            self.tracker.insert(
                message_id.to_string(),
                TrackContext {
                    state: TrackState::Pending,
                    tool_name: tool_name.to_string(),
                    rule_index: 0,
                    artifact_id: String::new(),
                    buffer: String::new(),
                    last_stream_char_count: 0,
                    delta_count: 0,
                },
            );
        }
        vec![]
    }

    fn on_tool_delta(&mut self, message_id: &str, delta: &str) -> Vec<AgentStreamEvent> {
        let Some(ctx) = self.tracker.get_mut(message_id) else {
            return vec![];
        };

        match ctx.state {
            TrackState::Pending => {
                ctx.buffer.push_str(delta);
                ctx.delta_count += 1;

                // 每积累 DELTA_THRESHOLD 次 delta 才尝试解析（降低解析频率）
                if ctx.delta_count < DELTA_THRESHOLD || ctx.delta_count % DELTA_THRESHOLD != 0 {
                    return vec![];
                }

                // 达到阈值倍数，尝试匹配规则
                let Some(candidates) = self.rules.get(&ctx.tool_name) else {
                    return vec![];
                };

                for (i, rule) in candidates.iter().enumerate() {
                    if args_match(ctx, rule) {
                        ctx.state = TrackState::Active;
                        ctx.rule_index = i;
                        ctx.artifact_id = format!("artifact_{}", Uuid::new_v4());
                        return vec![make_start(&rule.event_prefix, &ctx.artifact_id)];
                    }
                }

                // 所有规则的匹配字段均已有完整值但不匹配——放弃
                // 若字段值尚未闭合（None），保持 Pending 继续等下一个周期
                if candidates.iter().all(|r| all_fields_resolved(ctx, r)) {
                    ctx.state = TrackState::Abandoned;
                }
                vec![]
            }
            TrackState::Active => {
                ctx.buffer.push_str(delta);
                let Some(candidates) = self.rules.get(&ctx.tool_name) else {
                    return vec![];
                };
                let Some(rule) = candidates.get(ctx.rule_index) else {
                    return vec![];
                };

                // 有 stream_field 时提取增量 content
                if let Some(stream_field) = &rule.stream_field {
                    extract_stream_delta(ctx, stream_field, &rule.event_prefix)
                } else {
                    vec![]
                }
            }
            TrackState::Abandoned => vec![], // 已放弃，忽略后续 delta
        }
    }

    fn on_tool_end(&mut self, message_id: &str) -> Vec<AgentStreamEvent> {
        let Some(ctx) = self.tracker.remove(message_id) else {
            return vec![];
        };

        match ctx.state {
            TrackState::Active => {
                let Some(candidates) = self.rules.get(&ctx.tool_name) else {
                    return vec![];
                };
                let Some(rule) = candidates.get(ctx.rule_index) else {
                    return vec![];
                };
                // 解压完整 args
                let full_args = JsonFieldExtractor::try_parse_full(&ctx.buffer)
                    .unwrap_or(serde_json::Value::Object(Default::default()));
                vec![make_end(
                    &rule.event_prefix,
                    &ctx.artifact_id,
                    full_args,
                )]
            }
            TrackState::Pending => vec![], // 未匹配成功，放弃
            TrackState::Abandoned => vec![], // 已放弃
        }
    }
}

// ── 匹配与事件构造 ──

/// 检查规则的所有匹配字段是否已在 buffer 中有完整值（None 表示尚未闭合）
fn all_fields_resolved(ctx: &TrackContext, rule: &CompiledRule) -> bool {
    if rule.match_args.is_empty() {
        return true; // 无 args 约束时视为已解析
    }
    rule.match_args
        .iter()
        .all(|(field, _)| JsonFieldExtractor::extract_string(&ctx.buffer, field).is_some())
}

/// 匹配检查：buffer 中 args 键值是否与规则期望一致
fn args_match(ctx: &TrackContext, rule: &CompiledRule) -> bool {
    if rule.match_args.is_empty() {
        return true; // 无 args 约束，仅凭 tool_name
    }
    rule.match_args.iter().all(|(field, expected)| {
        JsonFieldExtractor::extract_string(&ctx.buffer, field).is_some_and(|v| v == *expected)
    })
}

/// start 事件
fn make_start(event_prefix: &str, artifact_id: &str) -> AgentStreamEvent {
    AgentStreamEvent::Custom {
        source: "artifact".into(),
        event_type: format!("{event_prefix}-start"),
        payload: serde_json::json!({ "artifactId": artifact_id }),
    }
}

/// content 事件
fn make_content(event_prefix: &str, artifact_id: &str, delta: &str) -> AgentStreamEvent {
    AgentStreamEvent::Custom {
        source: "artifact".into(),
        event_type: format!("{event_prefix}-content"),
        payload: serde_json::json!({ "artifactId": artifact_id, "delta": delta }),
    }
}

/// end 事件——解压完整 args
fn make_end(
    event_prefix: &str,
    artifact_id: &str,
    full_args: serde_json::Value,
) -> AgentStreamEvent {
    let mut payload = serde_json::json!({ "artifactId": artifact_id });
    if let Some(obj) = full_args.as_object() {
        for (k, v) in obj {
            payload[k] = v.clone();
        }
    }
    AgentStreamEvent::Custom {
        source: "artifact".into(),
        event_type: format!("{event_prefix}-end"),
        payload,
    }
}

/// 从 buffer 中提取 stream_field 的增量 content（字符级安全截断）
///
/// 使用 extract_partial_string：即使 content 字段的闭合引号尚未到达，
/// 也返回目前已累积解码的内容——这正是流式输出的语义。
fn extract_stream_delta(
    ctx: &mut TrackContext,
    stream_field: &str,
    event_prefix: &str,
) -> Vec<AgentStreamEvent> {
    let Some(current_value) =
        JsonFieldExtractor::extract_partial_string(&ctx.buffer, stream_field)
    else {
        return vec![]; // 字段尚未出现
    };

    let current_chars: Vec<char> = current_value.chars().collect();
    if current_chars.len() <= ctx.last_stream_char_count {
        return vec![]; // 无新增
    }

    let delta: String = current_chars[ctx.last_stream_char_count..].iter().collect();
    ctx.last_stream_char_count = current_chars.len();

    vec![make_content(event_prefix, &ctx.artifact_id, &delta)]
}
