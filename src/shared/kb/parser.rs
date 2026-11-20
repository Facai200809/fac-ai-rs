//! 文档解析插件（ADR-064 决策 2）。
//!
//! `DocumentParser` trait 输出统一 Markdown 中间格式；`ParserRegistry` 按
//! 扩展名路由。一期仅注册 `MarkdownParser`；二期新增 PDF/DOCX/HTML 解析器
//! 只需实现 trait 并注册，下游链路零改动。

use std::collections::HashMap;
use std::sync::Arc;

use super::NormalizedMarkdown;

/// 解析器输入：原始文件。
#[derive(Clone, Debug)]
pub struct RawDocument {
    pub file_name: String,
    pub content: String,
}

/// 文档解析器插件接口。
///
/// 输出统一 Markdown 中间格式——所有解析器的唯一契约。
#[async_trait::async_trait]
pub trait DocumentParser: Send + Sync {
    /// 支持的文件扩展名（小写、不含点，如 "md"）
    fn supported_extensions(&self) -> &'static [&'static str];

    /// 解析为统一 Markdown 中间格式；失败返回 Err（fail-fast，不静默降级）
    async fn parse(&self, raw: RawDocument) -> anyhow::Result<NormalizedMarkdown>;
}

/// 解析器注册表：按扩展名路由。
pub struct ParserRegistry {
    parsers: HashMap<String, Arc<dyn DocumentParser>>,
}

impl Default for ParserRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ParserRegistry {
    /// 空注册表
    pub fn new() -> Self {
        Self {
            parsers: HashMap::new(),
        }
    }

    /// 一期默认注册表（仅 MarkdownParser）
    pub fn with_defaults() -> Self {
        let mut reg = Self::new();
        reg.register(Arc::new(MarkdownParser));
        reg
    }

    /// 注册解析器（按其声明支持的扩展名）
    pub fn register(&mut self, parser: Arc<dyn DocumentParser>) {
        for ext in parser.supported_extensions() {
            self.parsers.insert(ext.to_ascii_lowercase(), parser.clone());
        }
    }

    /// 按扩展名路由解析；未知扩展名 → Err（fail-fast）
    pub async fn parse(&self, raw: RawDocument) -> anyhow::Result<NormalizedMarkdown> {
        let ext = raw
            .file_name
            .rsplit('.')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        let parser = self.parsers.get(&ext).ok_or_else(|| {
            anyhow::anyhow!(
                "不支持的文档格式：扩展名 .{ext}（一期仅支持 markdown；解析插件注册表无对应实现）"
            )
        })?;
        parser.parse(raw).await
    }
}

/// 一期 markdown 解析器：透传 + 规范化。
///
/// 规范化约定（ADR-064 决策 2，二期解析器输出须对齐）：
/// - 去 BOM；`\r\n`/`\r` → `\n`
/// - 去除行尾空白
/// - 文末确保单个换行
pub struct MarkdownParser;

#[async_trait::async_trait]
impl DocumentParser for MarkdownParser {
    fn supported_extensions(&self) -> &'static [&'static str] {
        &["md", "markdown"]
    }

    async fn parse(&self, raw: RawDocument) -> anyhow::Result<NormalizedMarkdown> {
        Ok(NormalizedMarkdown {
            content: normalize_markdown(&raw.content),
        })
    }
}

/// markdown 规范化（纯函数，便于测试）。
pub fn normalize_markdown(input: &str) -> String {
    let s = input.strip_prefix('\u{feff}').unwrap_or(input);
    let mut out = s.replace("\r\n", "\n").replace('\r', "\n");
    if out.ends_with("\n\n") {
        while out.ends_with("\n\n") {
            out.truncate(out.len() - 1);
        }
    }
    if !out.ends_with('\n') {
        out.push('\n');
    }
    // 行尾空白清理（保留换行符本身）
    let mut cleaned = String::with_capacity(out.len());
    for line in out.split_inclusive('\n') {
        match line.strip_suffix('\n') {
            Some(body) => {
                cleaned.push_str(body.trim_end_matches([' ', '\t']));
                cleaned.push('\n');
            }
            None => cleaned.push_str(line.trim_end_matches([' ', '\t'])),
        }
    }
    cleaned
}
