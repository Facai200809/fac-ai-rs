//! 标题生成模块单元测试（ADR-023）

use crate::agent::provider::{LlmProvider, ProviderResponse, StopReason};
use crate::agent::title::{clean_title, generate_title};
use crate::shared::schema::chat::ConversationHistory;

/// 预设返回单个响应的 Mock Provider
struct MockTitleProvider {
    text: Option<String>,
}

#[async_trait::async_trait]
impl LlmProvider for MockTitleProvider {
    async fn chat(
        &self,
        _history: &ConversationHistory,
        _tools: &[crate::agent::tool::ToolSpec],
    ) -> anyhow::Result<ProviderResponse> {
        Ok(ProviderResponse {
            stop_reason: StopReason::EndTurn,
            text: self.text.clone(),
            tool_calls: vec![],
            cost_usd: 0.0,
            reasoning: None,
                model: String::new(),
        prompt_tokens: None,
        completion_tokens: None,
    })
    }
}

#[test]
fn clean_title_去首尾空白() {
    assert_eq!(clean_title("  帮我写周报  "), "帮我写周报");
}

#[test]
fn clean_title_去首尾引号() {
    assert_eq!(clean_title("\"帮我写周报\""), "帮我写周报");
    assert_eq!(clean_title("「帮我写周报」"), "帮我写周报");
}

#[test]
fn clean_title_空串返回空() {
    assert_eq!(clean_title(""), "");
    assert_eq!(clean_title("   "), "");
}

#[test]
fn clean_title_超长按字符截断() {
    let long = "a".repeat(100);
    assert_eq!(clean_title(&long), "a".repeat(50));
}

#[tokio::test]
async fn generate_title_正常返回清洗后的标题() {
    let provider = MockTitleProvider {
        text: Some("\"周报撰写\"".into()),
    };
    let title = generate_title(&provider, "帮我写一份周报").await.unwrap();
    assert_eq!(title, "周报撰写");
}

#[tokio::test]
async fn generate_title_空文本返回错误() {
    let provider = MockTitleProvider { text: None };
    assert!(generate_title(&provider, "帮我写一份周报").await.is_err());
}
