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

// ── ADR-065：RRF 融合 ──

use crate::shared::kb::retrieval::{rrf_fuse, SearchHit};

fn hit(id: i64, score: f64, channel: &str) -> SearchHit {
    let (vector_score, keyword_score) = if channel == "v" { (Some(score), None) } else { (None, Some(score)) };
    SearchHit {
        kb_id: 1,
        document_id: id,
        chunk_id: id,
        seq: 0,
        content: format!("c{id}"),
        heading_path: vec![],
        document_title: format!("t{id}"),
        score,
        vector_score,
        keyword_score,
        fused_score: None,
        rerank_score: None,
        kg_score: None,
    }
}

#[test]
fn test_rrf_fuse_ranking_and_dedup() {
    // 向量通道序：1,2,3；关键词通道序：3,4 —— chunk 3 双通道命中应排第一
    let vec_ch = vec![hit(1, 0.9, "v"), hit(2, 0.8, "v"), hit(3, 0.7, "v")];
    let kw_ch = vec![hit(3, 1.0, "k"), hit(4, 0.5, "k")];
    let fused = rrf_fuse(&[vec_ch, kw_ch], 60);
    assert_eq!(fused[0].chunk_id, 3, "双通道命中应居首：{fused:?}");
    // 融合分 = 1/(60+3) + 1/(60+1)
    let expect = 1.0 / 63.0 + 1.0 / 61.0;
    assert!((fused[0].score - expect).abs() < 1e-12);
    assert_eq!(fused[0].fused_score, Some(expect));
    // 通道明细保留
    assert!(fused[0].vector_score.is_some() && fused[0].keyword_score.is_some());
    // 单通道命中按名次排在后面：1（向量第1）与 4（关键词第2）分值相同档位比较
    assert_eq!(fused.len(), 4);
}

#[test]
fn test_rrf_fuse_single_channel_fallback() {
    let fused = rrf_fuse(&[vec![hit(7, 0.5, "v")]], 60);
    assert_eq!(fused.len(), 1);
    assert!((fused[0].score - 1.0 / 61.0).abs() < 1e-12);
}

// ── ADR-065：FTS 分词器（tokenizer）──

use crate::shared::kb::tokenizer::{tokenize_for_fts, tokens_to_tsquery};

#[test]
fn test_tokenizer_cjk_bigram() {
    assert_eq!(tokenize_for_fts("保障房建设"), "保障 障房 房建 建设");
    assert_eq!(tokenize_for_fts("网"), "网");
}

#[test]
fn test_tokenizer_mixed_text() {
    assert_eq!(tokenize_for_fts("HNSW 索引与 ADR-064 决策"), "hnsw 索引 引与 adr 064 决策");
}

#[test]
fn test_tokenizer_punctuation_and_blank() {
    assert_eq!(tokenize_for_fts("你好，世界！Hello."), "你好 世界 hello");
    assert_eq!(tokenize_for_fts("   \n\t"), "");
}

#[test]
fn test_tsquery_join() {
    assert_eq!(tokens_to_tsquery("保障 障房 房建 建设"), "保障 or 障房 or 房建 or 建设");
    assert_eq!(tokens_to_tsquery(""), "");
}

// ── ADR-065：评测指标（kbval::metrics）──

use crate::kbval::metrics::{mrr_at_k, ndcg_at_k, recall_at_k};

#[test]
fn test_recall_at_k() {
    assert_eq!(recall_at_k(&[false, true, false, true], 2), 0.5);
    assert_eq!(recall_at_k(&[false, false], 2), 0.0);
    assert_eq!(recall_at_k(&[], 5), 0.0);
    assert_eq!(recall_at_k(&[true], 5), 1.0);
}

#[test]
fn test_mrr_at_k() {
    assert_eq!(mrr_at_k(&[false, true], 2), 0.5);
    assert_eq!(mrr_at_k(&[false, false], 10), 0.0);
}

#[test]
fn test_ndcg_at_k() {
    assert!((ndcg_at_k(&[1.0, 1.0, 0.0], 3) - 1.0).abs() < 1e-9);
    assert!(ndcg_at_k(&[0.0, 1.0], 2) < 1.0);
    assert_eq!(ndcg_at_k(&[0.0, 0.0], 2), 0.0);
}

// ── ADR-065：迁移回填分词与应用侧 tokenizer 同口径 ──

#[test]
fn test_migration_backfill_tokenizer_matches_shared() {
    let cases = [
        "保障房建设管理办法（试行）",
        "HNSW 索引与 ADR-064 决策 v2",
        "你好，世界！Hello. 123",
        "Mixed 中英 text；num=42",
        "   \n\t",
        "",
        "网",
    ];
    for c in cases {
        assert_eq!(
            crate::migration::m20261124_000001_kb_hybrid::tokenize_for_fts_backfill_for_test(c),
            crate::shared::kb::tokenizer::tokenize_for_fts(c),
            "口径不一致：{c}"
        );
    }
}

use crate::shared::kb::kg::{merge_extract_result, normalize_name, parse_loose_json, KgEntity, KgExtractResult, KgRelation};

// ── KG 抽取归一/解析/合并（ADR-067，从 shared::kb::kg 内联迁出，test-rule §1）──

#[test]
fn normalize_name_fullwidth_and_case() {
    assert_eq!(normalize_name("Ｈｕａｗｅｉ "), "huawei");
    assert_eq!(normalize_name("华为（ＡＢＣ）"), "华为(abc)");
    assert_eq!(normalize_name("  A  B "), "a b");
}

#[test]
fn parse_loose_json_strips_fence_and_prefix() {
    #[derive(serde::Deserialize)]
    struct R {
        v: i32,
    }
    let r: R = parse_loose_json("```json\n{\"v\": 1}\n```").unwrap();
    assert_eq!(r.v, 1);
    let r: R = parse_loose_json("结果如下：{\"v\": 2}").unwrap();
    assert_eq!(r.v, 2);
}

#[test]
fn merge_dedups_entities_and_relations() {
    let mut base = KgExtractResult {
        entities: vec![KgEntity {
            name: "华为技术有限公司".into(),
            aliases: vec!["华为".into()],
            entity_type: "组织".into(),
            description: "通信设备公司".into(),
        }],
        relations: vec![KgRelation {
            src_name: "华为".into(),
            dst_name: "鸿蒙".into(),
            relation_type: "研发".into(),
            description: "d".into(),
            keywords: vec!["操作系统".into()],
        }],
    };
    merge_extract_result(
        &mut base,
        KgExtractResult {
            entities: vec![KgEntity {
                name: "华为技术有限公司".into(),
                aliases: vec!["HUAWEI".into()],
                entity_type: "组织".into(),
                description: "".into(),
            }],
            relations: vec![KgRelation {
                src_name: "华为".into(),
                dst_name: "鸿蒙".into(),
                relation_type: "研发".into(),
                description: "d".into(),
                keywords: vec![],
            }],
        },
    );
    assert_eq!(base.entities.len(), 1);
    assert_eq!(base.entities[0].aliases.len(), 2);
    assert_eq!(base.relations.len(), 1);
}
