//! 产物流拦截 DSL 规则 DTO。

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// DSL 规则（对应前端用户填表 → gateway 存库 → agent 加载）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtifactRule {
    /// 匹配条件
    #[serde(rename = "match")]
    pub match_: MatchCondition,
    /// 输出配置
    pub output: OutputConfig,
}

/// 匹配条件
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MatchCondition {
    /// 工具名称（ToolStart 时比对）
    pub tool_name: String,
    /// args 字段匹配（键值精确匹配；空 `{}` 表示仅凭 tool_name）
    #[serde(default)]
    pub args: Map<String, Value>,
}

/// 输出配置
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutputConfig {
    /// 自定义事件 type 前缀（如 "artifact-class-plan"）
    pub event_prefix: String,
    /// 流式输出字段名（如 "content"）；为空则只输出 start + end
    pub stream_field: Option<String>,
}
