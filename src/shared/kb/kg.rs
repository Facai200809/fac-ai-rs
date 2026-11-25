//! 三期知识图谱（ADR-067）：实体/关系抽取 + 查询关键词提取。
//!
//! LightRAG 式轻量路线：每 chunk 一次 LLM 抽取（OpenAI 兼容 /chat/completions，
//! 固定 JSON 输出），查询期一次 local/global 关键词提取。KG 是检索的**增强**
//! 不是依赖：本模块任何失败都由调用方降级（worker 不阻塞 ready、检索退回
//! 二期双通道），不改变既有语义。
//!
//! LLM 客户端与 `embedding.rs` 同风格（reqwest + OpenAI 兼容端点，配置内联于
//! `[kb]` kg 段）；shared 层不依赖 agent 的 provider 层（依赖方向红线）。

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::time::Duration;

use crate::shared::kb::chunker::Chunk;

/// 抽取出的实体（规范名优先全称，附别名）。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct KgEntity {
    pub name: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub entity_type: String,
    #[serde(default)]
    pub description: String,
}

/// 抽取出的关系（实体名引用，写入时按归一名映射实体 id）。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct KgRelation {
    pub src_name: String,
    pub dst_name: String,
    #[serde(default)]
    pub relation_type: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub keywords: Vec<String>,
}

/// 单 chunk 抽取结果。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct KgExtractResult {
    #[serde(default)]
    pub entities: Vec<KgEntity>,
    #[serde(default)]
    pub relations: Vec<KgRelation>,
}

/// 查询关键词提取结果（LightRAG 双层：local 实体词 / global 主题词）。
#[derive(Clone, Debug, Default, serde::Deserialize)]
pub struct KgQueryKeywords {
    #[serde(default)]
    pub local: Vec<String>,
    #[serde(default)]
    pub global: Vec<String>,
}

impl KgQueryKeywords {
    /// 合并去重后的全部关键词（向量匹配输入）。
    pub fn all(&self) -> Vec<String> {
        let mut all: Vec<String> = Vec::new();
        for kw in self.local.iter().chain(self.global.iter()) {
            let kw = kw.trim();
            if !kw.is_empty() && !all.iter().any(|k| k == kw) {
                all.push(kw.to_string());
            }
        }
        all
    }
}

/// KG 实体/关系抽取器（ADR-067 决策 1，升级一期占位接口）。
#[async_trait]
pub trait KgExtractor: Send + Sync {
    /// 模型名（日志用）
    fn model(&self) -> &str;
    /// 逐 chunk 抽取，返回 (chunk.seq, result) 对齐；单 chunk 失败 Err 由调用方降级。
    async fn extract(&self, chunks: &[Chunk]) -> anyhow::Result<Vec<(i32, KgExtractResult)>>;
}

/// 查询关键词提取器（ADR-067 决策 4）。
#[async_trait]
pub trait KgQueryRewriter: Send + Sync {
    /// query → local/global 关键词；失败 Err 由检索侧降级（KG 通道跳过）。
    async fn keywords(&self, query: &str) -> anyhow::Result<KgQueryKeywords>;
}

/// 实体名归一键（ADR-067 决策 3 必做层）：trim + 全角→半角 + 小写。
/// 纯函数，供写入侧与单测共用。
pub fn normalize_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.trim().chars() {
        let mut c = ch;
        if let Some(ascii) = fullwidth_to_ascii(c) {
            c = ascii as char;
        }
        // 不可见空白折叠为普通空格
        if c.is_whitespace() {
            out.push(' ');
        } else {
            out.extend(c.to_lowercase());
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 全角 ASCII 区（FF01–FF5E）→ 半角映射；返回 None 表示非全角。
fn fullwidth_to_ascii(c: char) -> Option<u8> {
    let code = c as u32;
    if (0xFF01..=0xFF5E).contains(&code) {
        Some((code - 0xFEE0) as u8)
    } else {
        None
    }
}

// ── OpenAI 兼容 chat 最小客户端 ──────────────────────────────────────

#[derive(Clone, Debug)]
pub struct LlmKgClient {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    /// 抽取 gleaning 追问轮数（0 = 不追问）
    pub max_gleaning: u32,
    pub client: reqwest::Client,
}

#[derive(Serialize, Debug)]
struct ChatRequest {
    model: String,
    messages: Vec<ChatMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    response_format: Option<serde_json::Value>,
    temperature: f32,
}

#[derive(Serialize, Clone, Debug)]
struct ChatMessage {
    role: String,
    content: String,
}

impl ChatMessage {
    fn system(content: impl Into<String>) -> Self {
        Self {
            role: "system".to_string(),
            content: content.into(),
        }
    }
    fn user(content: impl Into<String>) -> Self {
        Self {
            role: "user".to_string(),
            content: content.into(),
        }
    }
}

#[derive(Deserialize, Debug)]
struct ChatResponse {
    choices: Vec<ChatChoice>,
}

#[derive(Deserialize, Debug)]
struct ChatChoice {
    message: ChatChoiceMessage,
}

#[derive(Deserialize, Debug)]
struct ChatChoiceMessage {
    content: Option<String>,
}

const EXTRACT_SYSTEM: &str = "你是知识图谱构建专家。从给定文本中抽取实体与实体间关系。要求：\
实体 name 用规范名（优先全称，aliases 给出简称/别名）；entity_type 从 \
[人物, 组织, 地点, 时间, 产品, 概念, 技术, 其他] 中选择；description 用一句中文短语概括；\
关系 description 与 keywords 用中文短语（keywords 为该关系的全局主题关键词，便于按主题检索）；\
忽略参考文献、引用编号、目录类内容；文本中没有可抽取内容时输出空数组。\
只输出 JSON，不要输出其他文字：\n\
{\"entities\":[{\"name\":\"...\",\"aliases\":[],\"entity_type\":\"...\",\"description\":\"...\"}],\
\"relations\":[{\"src_name\":\"...\",\"dst_name\":\"...\",\"relation_type\":\"...\",\"description\":\"...\",\"keywords\":[]}]}";

const KEYWORDS_SYSTEM: &str = "你是检索查询分析专家。对给定查询提取两组关键词：\
local 为查询中出现的具体实体词（人名/组织/产品/地点等）；global 为查询涉及的主题/概念词（用于关联检索）。\
各 0-5 个中文短语；只输出 JSON：{\"local\":[],\"global\":[]}";

impl LlmKgClient {
    async fn chat_async(&self, messages: Vec<ChatMessage>, json_mode: bool) -> anyhow::Result<String> {
        let url = format!("{}/chat/completions", self.base_url.trim_end_matches('/'));
        let body = ChatRequest {
            model: self.model.clone(),
            messages,
            response_format: if json_mode {
                Some(serde_json::json!({"type": "json_object"}))
            } else {
                None
            },
            temperature: 0.0,
        };
        let resp = self
            .client
            .post(&url)
            .bearer_auth(&self.api_key)
            .json(&body)
            .timeout(Duration::from_secs(120))
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("KG chat 请求失败（{url}）：{e}"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text: String = resp.text().await.unwrap_or_default().chars().take(500).collect();
            anyhow::bail!("KG chat 请求失败：HTTP {status}，body：{text}");
        }
        let parsed: ChatResponse = resp
            .json()
            .await
            .map_err(|e| anyhow::anyhow!("KG chat 响应解析失败：{e}"))?;
        parsed
            .choices
            .into_iter()
            .next()
            .and_then(|c| c.message.content)
            .ok_or_else(|| anyhow::anyhow!("KG chat 返回为空"))
    }
}

/// 剥 ```json 围栏并解析 JSON（容错：模型常带围栏或前后缀文字）。
pub fn parse_loose_json<T: serde::de::DeserializeOwned>(raw: &str) -> anyhow::Result<T> {
    let trimmed = raw.trim();
    let candidate = if let Some(start) = trimmed.find('{') {
        if let Some(end_rel) = trimmed.rfind('}') {
            if end_rel > start {
                &trimmed[start..=end_rel]
            } else {
                trimmed
            }
        } else {
            trimmed
        }
    } else {
        trimmed
    };
    serde_json::from_str(candidate).map_err(|e| anyhow::anyhow!("JSON 解析失败：{e}"))
}

#[async_trait]
impl KgExtractor for LlmKgClient {
    fn model(&self) -> &str {
        &self.model
    }

    async fn extract(&self, chunks: &[Chunk]) -> anyhow::Result<Vec<(i32, KgExtractResult)>> {
        let mut out = Vec::with_capacity(chunks.len());
        for chunk in chunks {
            let content = format!("文本：\n{}", chunk.content);
            let mut messages = vec![
                ChatMessage::system(EXTRACT_SYSTEM),
                ChatMessage::user(content.clone()),
            ];
            // 首轮（解析失败重试一次，温度 0 保证一致性）
            let mut raw = self.chat_async(messages.clone(), true).await?;
            let mut result: KgExtractResult = match parse_loose_json(&raw) {
                Ok(r) => r,
                Err(_) => {
                    raw = self.chat_async(messages.clone(), false).await?;
                    parse_loose_json(&raw)?
                }
            };
            // gleaning 追问（可配轮数，ADR-067 决策 3）
            for _ in 0..self.max_gleaning {
                let found = serde_json::to_string(&result)?;
                messages.push(ChatMessage::user(format!(
                    "已抽取：{found}\n\n还有遗漏的实体或关系吗？没有则输出空数组。只输出相同结构的 JSON。"
                )));
                let more_raw = self.chat_async(messages.clone(), true).await?;
                let more: KgExtractResult = parse_loose_json(&more_raw)?;
                merge_extract_result(&mut result, more);
            }
            out.push((chunk.seq, result));
        }
        Ok(out)
    }
}

/// 合并 gleaning 结果（同归一名实体去重，关系按三元组+类型去重）。
pub fn merge_extract_result(base: &mut KgExtractResult, extra: KgExtractResult) {
    for e in extra.entities {
        let norm = normalize_name(&e.name);
        if norm.is_empty() {
            continue;
        }
        if let Some(existing) = base
            .entities
            .iter_mut()
            .find(|x| normalize_name(&x.name) == norm)
        {
            for a in e.aliases {
                if !existing.aliases.contains(&a) {
                    existing.aliases.push(a);
                }
            }
            if existing.description.is_empty() {
                existing.description = e.description;
            }
        } else {
            base.entities.push(e);
        }
    }
    for r in extra.relations {
        let src = normalize_name(&r.src_name);
        let dst = normalize_name(&r.dst_name);
        if base.relations.iter().any(|x| {
            normalize_name(&x.src_name) == src
                && normalize_name(&x.dst_name) == dst
                && x.relation_type == r.relation_type
        }) {
            continue;
        }
        base.relations.push(r);
    }
}

#[async_trait]
impl KgQueryRewriter for LlmKgClient {
    async fn keywords(&self, query: &str) -> anyhow::Result<KgQueryKeywords> {
        let messages = vec![
            ChatMessage::system(KEYWORDS_SYSTEM),
            ChatMessage::user(query.to_string()),
        ];
        let raw = self.chat_async(messages, true).await?;
        parse_loose_json(&raw)
    }
}

/// 从 `[kb]` 配置段构建 KG LLM 客户端（未配置 model/base-url → None）。
pub fn from_config(cfg: &crate::shared::config::loader::KbConfig) -> Option<LlmKgClient> {
    if !cfg.kg_enable || cfg.kg_model.trim().is_empty() || cfg.kg_base_url.trim().is_empty() {
        return None;
    }
    Some(LlmKgClient {
        base_url: cfg.kg_base_url.clone(),
        api_key: cfg.kg_api_key.clone(),
        model: cfg.kg_model.clone(),
        max_gleaning: cfg.kg_max_gleaning,
        client: reqwest::Client::new(),
    })
}
