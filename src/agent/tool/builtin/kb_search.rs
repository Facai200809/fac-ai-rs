//! `kb_search` 工具（ADR-064 决策 7）——agent 侧知识库检索入口。
//!
//! 门禁第 1 层（工具注册门禁）在装配点落实：本工具只在 agent 存在
//! 「已关联且启用」的知识库时才会被注册（见 repl.rs / mod.rs 装配点），
//! 未关联的 agent 工具列表中不存在本工具。
//!
//! 工具参数刻意**不暴露 kb_id**——检索范围恒为装配时确认的白名单，
//! 每次调用再经 `KbService`（门禁第 2 层）重新校验，模型无法扩大范围。

use serde_json::json;

use crate::agent::tool::{Tool, ToolContext};
use crate::shared::kb::service::KbService;
use crate::shared::schema::chat::ToolResult;

pub const KB_SEARCH_TOOL_NAME: &str = "kb_search";

/// 知识库检索工具。
pub struct KbSearchTool {
    service: std::sync::Arc<KbService>,
    /// 检索主体 agent（白名单以该 agent 的绑定关系为准）
    agent_id: i64,
    /// 默认 Top-K（来自 [kb] search-top-k 配置）
    default_top_k: usize,
}

impl KbSearchTool {
    /// 装配点已确认白名单非空后调用。
    pub fn new(service: std::sync::Arc<KbService>, agent_id: i64, default_top_k: usize) -> Self {
        Self {
            service,
            agent_id,
            default_top_k,
        }
    }
}

#[async_trait::async_trait]
impl Tool for KbSearchTool {
    fn name(&self) -> &str {
        KB_SEARCH_TOOL_NAME
    }

    fn description(&self) -> &str {
        "在当前 agent 关联的知识库中检索项目文档，返回最相关的文档片段（含标题、章节路径、内容与相关度）。回答项目知识类问题前先用本工具检索，引用结果时注明来源文档标题与章节。"
    }

    fn schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "检索查询（自然语言，可含关键词）"
                },
                "top_k": {
                    "type": "integer",
                    "description": "返回条数上限（可选，默认 5，最大 20）"
                }
            },
            "required": ["query"]
        })
    }

    fn read_only(&self) -> bool {
        true
    }

    async fn call(&self, args: serde_json::Value, ctx: &ToolContext) -> ToolResult {
        let query = args
            .get("query")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("");
        if query.is_empty() {
            return ToolResult::error(&ctx.session_id, "query 不能为空");
        }
        let top_k = args
            .get("top_k")
            .and_then(|v| v.as_u64())
            .map(|v| (v as usize).min(20))
            .unwrap_or(self.default_top_k)
            .max(1);

        // 门禁第 2 层：服务层白名单校验（kb_ids 由 DB binding 决定，不取自参数）
        match self
            .service
            .search_for_agent(ctx.tenant_id, self.agent_id, query, top_k)
            .await
        {
            Ok(hits) => ToolResult::ok(
                &ctx.session_id,
                serde_json::to_string(&serde_json::json!({
                    "query": query,
                    "count": hits.len(),
                    "hits": hits,
                }))
                .unwrap_or_else(|_| "{}".to_string()),
            ),
            Err(e) => {
                tracing::warn!(error = %e, "kb_search 检索失败");
                ToolResult::error(&ctx.session_id, format!("知识库检索失败：{e:#}"))
            }
        }
    }
}
