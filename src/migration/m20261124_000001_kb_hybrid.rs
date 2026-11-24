//! 增量迁移：知识库检索质量二期（ADR-065）。
//!
//! - `kb_chunks` 增 `content_tokens`（空格分隔 FTS tokens，应用侧分词——不依赖
//!   zhparser/pg_jieba 中文分词扩展）与 `content_tsv`（生成列，PG12+ STORED）；
//! - 建 GIN 索引 `idx_kb_chunks_tsv`（关键词通道）；
//! - 存量 chunk 批量回填 tokens。
//!
//! ⚠️ 同口径约束：回填函数与本迁移内置实现必须与
//! `shared::kb::tokenizer::tokenize_for_fts` 输出逐串一致
//! （迁移模块不引业务模块，依赖方向红线；单测断言两侧一致）。

use sea_orm::Statement;
use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

const BATCH: i64 = 500;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared(
                "ALTER TABLE kb_chunks
                 ADD COLUMN IF NOT EXISTS content_tokens text NOT NULL DEFAULT ''",
            )
            .await?;
        // 生成列：tsvector 由 PG 从 content_tokens 维护，写入方无需自行拼装
        manager
            .get_connection()
            .execute_unprepared(
                "ALTER TABLE kb_chunks
                 ADD COLUMN IF NOT EXISTS content_tsv tsvector
                 GENERATED ALWAYS AS (to_tsvector('simple', content_tokens)) STORED",
            )
            .await?;
        // GIN 索引（原生 SQL：sea-query Index DSL 缺省 btree，tsvector 必须 GIN）
        manager
            .get_connection()
            .execute_unprepared(
                "CREATE INDEX IF NOT EXISTS idx_kb_chunks_tsv ON kb_chunks USING GIN (content_tsv)",
            )
            .await?;

        // 存量回填（批处理按 id 分页，未回填行为空 tokens）
        let conn = manager.get_connection();
        loop {
            let rows = conn
                .query_all_raw(Statement::from_string(
                    manager.get_database_backend(),
                    format!(
                        "SELECT id, content FROM kb_chunks
                         WHERE content_tokens = '' ORDER BY id LIMIT {BATCH}"
                    ),
                ))
                .await?;
            if rows.is_empty() {
                break;
            }
            for row in rows {
                let id: i64 = row.try_get_by_index(0)?;
                let content: String = row.try_get_by_index(1)?;
                let tokens = tokenize_for_fts_backfill(&content);
                conn
                    .execute_raw(Statement::from_sql_and_values(
                        manager.get_database_backend(),
                        "UPDATE kb_chunks SET content_tokens = $1 WHERE id = $2",
                        [tokens.into(), id.into()],
                    ))
                    .await?;
            }
        }
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        // GIN 索引随列删除；生成列依赖 content_tokens，先删 tsv
        manager
            .get_connection()
            .execute_unprepared("ALTER TABLE kb_chunks DROP COLUMN IF EXISTS content_tsv")
            .await?;
        manager
            .get_connection()
            .execute_unprepared("ALTER TABLE kb_chunks DROP COLUMN IF EXISTS content_tokens")
            .await?;
        Ok(())
    }
}


/// 供单测断言「迁移回填分词与 shared::kb::tokenizer 同口径」（src/test/unit/kb_test）。
pub fn tokenize_for_fts_backfill_for_test(text: &str) -> String {
    tokenize_for_fts_backfill(text)
}

/// 存量回填分词（与 `shared::kb::tokenizer::tokenize_for_fts` 同口径的独立实现：
/// CJK 连续串双字 bigram，拉丁/数字串成词 lowercase，其余剔除）。
fn tokenize_for_fts_backfill(text: &str) -> String {
    fn is_cjk(c: char) -> bool {
        matches!(c as u32,
            0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0xF900..=0xFAFF | 0x20000..=0x2A6DF)
    }
    fn is_word(c: char) -> bool {
        c.is_ascii_alphanumeric()
    }
    let mut tokens: Vec<String> = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if is_cjk(c) {
            let mut j = i;
            while j < chars.len() && is_cjk(chars[j]) {
                j += 1;
            }
            let seg = &chars[i..j];
            if seg.len() == 1 {
                tokens.push(seg[0].to_string());
            } else {
                for w in seg.windows(2) {
                    tokens.push(w.iter().collect());
                }
            }
            i = j;
        } else if is_word(c) {
            let mut j = i;
            while j < chars.len() && is_word(chars[j]) {
                j += 1;
            }
            tokens.push(chars[i..j].iter().collect::<String>().to_lowercase());
            i = j;
        } else {
            i += 1;
        }
    }
    tokens.join(" ")
}
