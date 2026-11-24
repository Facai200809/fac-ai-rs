//! FTS 分词器（ADR-065 决策 2）。
//!
//! 目标：不依赖 PG 中文分词扩展（zhparser/pg_jieba 托管环境不可控），
//! 在应用侧把文本切成空格分隔的 tokens，写入 `kb_chunks.content_tokens`，
//! 由生成列 `content_tsv = to_tsvector('simple', content_tokens)` 维护 tsvector。
//!
//! 规则（纯函数，确定性）：
//! - CJK 连续串 → 双字 bigram 滑窗（长度 1 时保留单字）；
//! - 拉丁字母/数字连续串 → 一个词元（lowercase）；
//! - 其余（空白/标点/符号）为分隔符剔除。
//!
//! ⚠️ 同口径约束：migration `m20261124_000001` 内为存量回填实现了同一规则的
//! 独立函数（迁移模块不引业务模块，依赖方向红线）；单测断言两侧输出一致。

/// 判断是否 CJK 字符（基本平面常用区 + 兼容区）。
fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x4E00..=0x9FFF    // CJK 统一表意文字
        | 0x3400..=0x4DBF  // 扩展 A
        | 0xF900..=0xFAFF  // 兼容表意文字
        | 0x20000..=0x2A6DF // 扩展 B
    )
}

/// 判断是否拉丁字母或数字（成词字符）。
fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric()
}

/// FTS 分词：输出空格分隔的 tokens（可直接落 `content_tokens` 列）。
pub fn tokenize_for_fts(text: &str) -> String {
    let mut tokens: Vec<String> = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if is_cjk(c) {
            // CJK 连续串 → bigram 滑窗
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
            // 拉丁/数字连续串 → 单词元（lowercase）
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

/// tokens → `websearch_to_tsquery('simple', ...)` 的查询串。
///
/// 以 " or " 连接，任一 token 命中即召回（OR 语义，通道内由 ts_rank_cd 排序）；
/// tokens 为空 → 返回空串（调用方据此短路跳过关键词通道）。
pub fn tokens_to_tsquery(tokens: &str) -> String {
    tokens
        .split_whitespace()
        // websearch_to_tsquery 语法字符防护：词元本身只含 CJK/字母数字，此处双保险
        .map(|t| t.replace(['\'', '"', '\\', '(', ')', '*', ':', '!', '<', '>', '&', '|', '-'], ""))
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join(" or ")
}
