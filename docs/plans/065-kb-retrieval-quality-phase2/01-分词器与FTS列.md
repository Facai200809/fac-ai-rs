# 步骤 1：分词器与 FTS 列

> 文件：`src/shared/kb/tokenizer.rs`、`src/migration/m20261124_000001_kb_hybrid.rs`、`src/worker/kb_pipeline.rs`、`src/shared/models/kb.rs`
> 依赖：无

## 目标

中文/混合文本 → FTS tokens（纯函数）；kb_chunks 增加 `content_tokens` 与 `content_tsv` 生成列 + GIN 索引；存量回填；ingestion 写入时回填 tokens。

## 核心定义

```rust
// src/shared/kb/tokenizer.rs
/// FTS 分词器（ADR-065 决策 2）：CJK 连续串切双字 bigram，
/// 拉丁/数字串成词；标点/空白剔除；输出空格分隔 tokens。
pub fn tokenize_for_fts(text: &str) -> String { ... }
/// tokens → websearch_to_tsquery('simple', ...) 的查询串（" or " 连接）
pub fn tokens_to_tsquery(tokens: &str) -> String { ... }
```

迁移（原生 SQL，不引业务模块；内含同口径回填函数）：

```sql
ALTER TABLE kb_chunks ADD COLUMN content_tokens text NOT NULL DEFAULT '';
ALTER TABLE kb_chunks ADD COLUMN content_tsv tsvector
  GENERATED ALWAYS AS (to_tsvector('simple', content_tokens)) STORED;
CREATE INDEX idx_kb_chunks_tsv ON kb_chunks USING GIN (content_tsv);
-- 存量回填：批处理按 id 分页，回填逻辑与 tokenize_for_fts 同口径（迁移内独立实现）
```

`kb_chunk::Model/ActiveModel` 增加 `content_tokens: String`；`insert_chunks` 写入 `tokenize_for_fts(&c.content)`。

## 调用关系

```
worker/kb_pipeline::insert_chunks → tokenizer::tokenize_for_fts → kb_chunks.content_tokens
                                     （content_tsv 由 PG 生成列自动维护）
migration（存量行）→ 内置同口径分词 → UPDATE content_tokens
```

## 设计要点

1. 生成列把「tokens→tsvector」固化在库内，检索与写入方无需各自拼 tsvector，杜绝不一致。
2. 迁移内重复实现分词而非引业务模块（migration 只依赖迁移框架，依赖方向红线）；两侧一致性由单测断言（步骤 1 测试：同一输入集迁移版与应用版输出逐串相等）。
3. bigram 窗口滑过 CJK 串（长度 1 时输出单字），latin 词元 lowercase。
