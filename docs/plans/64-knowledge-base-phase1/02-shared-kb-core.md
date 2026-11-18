# 02 shared/kb 核心：解析插件 + 切片器 + KG 占位

## `src/shared/kb/mod.rs`（新建）

- `pub mod parser; pub mod chunker; pub mod kg;`
- 共享类型：`NormalizedMarkdown { content: String }`（统一中间格式，一期即规范化后的 markdown 文本）。

## `src/shared/kb/parser.rs`

```rust
pub struct RawDocument { pub file_name: String, pub content: String }

#[async_trait]
pub trait DocumentParser: Send + Sync {
    fn supported_extensions(&self) -> &'static [&'static str];
    async fn parse(&self, raw: RawDocument) -> anyhow::Result<NormalizedMarkdown>;
}

/// 注册表：按扩展名路由（一期仅 markdown）
pub struct ParserRegistry { parsers: HashMap<String, Arc<dyn DocumentParser>> }
impl ParserRegistry {
    pub fn with_defaults() -> Self;              // 注册 MarkdownParser
    pub fn register(&mut self, parser: Arc<dyn DocumentParser>);
    pub fn parse(&self, raw: RawDocument) -> anyhow::Result<NormalizedMarkdown>; // 未知扩展名 → Err（fail-fast，不做静默文本降级）
}

/// 一期实现：透传 + 规范化（\r\n → \n；去除 BOM；确保末尾单换行）
pub struct MarkdownParser;
```

## `src/shared/kb/chunker.rs`

结构化切分器（纯函数，便于测试）：

```rust
pub struct Chunk { pub seq: i32, pub content: String, pub heading_path: Vec<String>, pub char_start: usize, pub char_end: usize }
pub struct ChunkerConfig { pub max_chars: usize /*默认 1600*/, pub overlap_chars: usize /*默认 200*/, pub min_chars: usize /*默认 50，末块并入前块*/ }
pub fn chunk_markdown(md: &NormalizedMarkdown, cfg: &ChunkerConfig) -> Vec<Chunk>
```

算法：
1. 逐行扫描，识别 ATX 标题（`#{1,6} `）维护 heading_path 栈；按标题分段（section）。
2. 段内按空行段落聚组，超 `max_chars` 的段落按句子/换行再切，带 `overlap_chars` 重叠。
3. `char_start/char_end` 记录在规范化文本中的字符区间（引用溯源用）。

## `src/shared/kb/kg.rs`（三期占位，只留接口）

```rust
/// 三期 KG 抽取器占位（ADR-064 决策 8）：输入存量 chunk，输出实体/关系，一期不实现。
#[async_trait]
pub trait KgExtractor: Send + Sync { async fn extract(&self, chunks: &[Chunk]) -> anyhow::Result<serde_json::Value>; }
```
