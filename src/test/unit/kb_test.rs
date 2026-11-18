//! 知识库一期单元测试（ADR-064）：解析器规范化/注册表路由、结构化切片、
//! embedding 批量协议（HTTP mock 走纯函数断言）、门禁白名单纯语义。

use crate::shared::kb::chunker::{chunk_markdown, Chunk, ChunkerConfig};
use crate::shared::kb::parser::{
    normalize_markdown, DocumentParser, MarkdownParser, ParserRegistry, RawDocument,
};

// ── parser ──

#[tokio::test]
async fn test_markdown_parser_normalizes() {
    let raw = RawDocument {
        file_name: "a.md".into(),
        content: "\u{feff}# 标题\r\n正文行  \r\n\r\n\r\n".into(),
    };
    let md = MarkdownParser.parse(raw).await.unwrap();
    // 规范化：去 BOM、CRLF→LF、行尾空白清理、文末收敛为单换行
    assert_eq!(md.content, "# 标题\n正文行\n");
}

#[tokio::test]
async fn test_registry_rejects_unknown_extension() {
    let reg = ParserRegistry::with_defaults();
    let raw = RawDocument {
        file_name: "doc.pdf".into(),
        content: "x".into(),
    };
    // 一期仅 markdown：未知扩展名 fail-fast（不静默降级）
    assert!(reg.parse(raw).await.is_err());
}

#[tokio::test]
async fn test_registry_routes_by_extension() {
    let reg = ParserRegistry::with_defaults();
    for name in ["a.md", "b.markdown"] {
        let md = reg
            .parse(RawDocument {
                file_name: name.into(),
                content: "内容".into(),
            })
            .await
            .unwrap();
        assert_eq!(md.content, "内容\n");
    }
}

// ── chunker ──

#[test]
fn test_chunk_heading_paths() {
    let md = crate::shared::kb::NormalizedMarkdown {
        content: "# A\na 段落\n\n## B\nb 段落\n".into(),
    };
    let cfg = ChunkerConfig {
        min_chars: 1, // 关闭末块并入，聚焦标题路径断言
        ..ChunkerConfig::default()
    };
    let chunks = chunk_markdown(&md, &cfg);
    assert_eq!(chunks.len(), 2);
    assert_eq!(chunks[0].heading_path, vec!["A".to_string()]);
    assert_eq!(chunks[1].heading_path, vec!["A".to_string(), "B".to_string()]);
    assert!(chunks[0].content.contains("a 段落"));
    assert!(chunks[1].content.contains("b 段落"));
    assert_eq!(chunks[0].seq, 0);
    assert_eq!(chunks[1].seq, 1);
}

#[test]
fn test_chunk_long_text_split_with_overlap() {
    let long = "句。".repeat(2000); // 4000 字符，远超 max_chars
    let md = crate::shared::kb::NormalizedMarkdown {
        content: format!("# 长文\n{long}\n"),
    };
    let cfg = ChunkerConfig {
        max_chars: 800,
        overlap_chars: 100,
        min_chars: 50,
    };
    let chunks = chunk_markdown(&md, &cfg);
    assert!(chunks.len() > 1, "长文应被切开");
    for c in &chunks {
        assert!(c.content.chars().count() <= 900, "chunk 超长：{}", c.content.chars().count());
        assert!(!c.content.trim().is_empty());
        assert!(c.char_start <= c.char_end);
    }
}

#[test]
fn test_chunk_tail_merge_small_last() {
    let md = crate::shared::kb::NormalizedMarkdown {
        content: "# T\n正文段落一。\n\n尾。\n".into(),
    };
    let chunks = chunk_markdown(&md, &ChunkerConfig::default());
    // "尾。"（< min_chars）应并入前块，不产生碎片 chunk
    assert_eq!(chunks.len(), 1);
    assert!(chunks[0].content.contains("尾。"));
}

#[test]
fn test_chunk_char_range_maps_back_to_source() {
    let content = "# 标题\n若干正文内容在这里\n";
    let md = crate::shared::kb::NormalizedMarkdown {
        content: content.to_string(),
    };
    let chunks: Vec<Chunk> = chunk_markdown(&md, &ChunkerConfig::default());
    assert!(!chunks.is_empty());
    for c in &chunks {
        let sliced: String = content.chars().collect::<Vec<_>>()[c.char_start..c.char_end]
            .iter()
            .collect();
        assert!(sliced.contains(&c.content) || c.content.contains(sliced.trim()));
    }
}
