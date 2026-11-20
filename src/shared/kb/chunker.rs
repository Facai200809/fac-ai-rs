//! 结构化切片器（ADR-064 决策 3）。
//!
//! 按 markdown 标题层级切 section，段内按段落/句子边界再切，
//! 记录 heading_path 与规范化文本中的字符区间（引用溯源）。
//! 纯函数实现，不引入 token 精确计数重依赖（以字符近似长度控制，
//! 二期可替换/增强，不影响下游接口）。

use super::NormalizedMarkdown;

/// 切片配置。
#[derive(Clone, Debug)]
pub struct ChunkerConfig {
    /// 单 chunk 目标最大字符数
    pub max_chars: usize,
    /// 相邻 chunk 重叠字符数
    pub overlap_chars: usize,
    /// 末块最小字符数（小于该值并入前一块，避免碎片 chunk）
    pub min_chars: usize,
}

impl Default for ChunkerConfig {
    fn default() -> Self {
        Self {
            max_chars: 1600,
            overlap_chars: 200,
            min_chars: 50,
        }
    }
}

/// 切片产物（入库 kb_chunks 前的中间结构）。
#[derive(Clone, Debug, PartialEq)]
pub struct Chunk {
    pub seq: i32,
    pub content: String,
    pub heading_path: Vec<String>,
    pub char_start: usize,
    pub char_end: usize,
}

/// 对规范化 markdown 做结构化切片（纯函数，便于测试）。
pub fn chunk_markdown(md: &NormalizedMarkdown, cfg: &ChunkerConfig) -> Vec<Chunk> {
    let text = &md.content;
    let char_count = text.chars().count();
    let mut raw: Vec<(Vec<String>, usize, usize)> = Vec::new(); // (heading_path, start, end)

    // 1. 按标题切 section（含各标题自身所属段落）
    let mut heading: Vec<String> = Vec::new();
    let mut section_start = 0usize;
    let mut offset = 0usize; // 字符偏移（按 chars 计）
    for line in split_lines_keepends(text) {
        let line_len = line.chars().count();
        let trimmed = line.trim_end();
        if is_atx_heading(trimmed) {
            // 上一个 section 收口（区间向前收缩到标题行前，避免把标题前空行算进上文）
            let head_start = offset;
            if head_start > section_start {
                push_section(&mut raw, heading.clone(), section_start, head_start, text);
            }
            let level = heading_level(trimmed);
            let title = trimmed[level..].trim().to_string();
            heading.truncate(level - 1);
            heading.push(title);
            section_start = head_start;
        }
        offset += line_len;
    }
    if char_count > section_start {
        push_section(&mut raw, heading.clone(), section_start, char_count, text);
    }

    // 2. section 内超长时按段落边界细切 + 重叠
    let mut chunks: Vec<Chunk> = Vec::new();
    for (path, start, end) in raw {
        let seg: String = char_slice(text, start, end);
        for (rs, re, piece) in split_long(&seg, cfg) {
            let content = piece.trim().to_string();
            if content.is_empty() {
                continue;
            }
            chunks.push(Chunk {
                seq: 0,
                content,
                heading_path: path.clone(),
                char_start: start + rs,
                char_end: start + re,
            });
        }
    }

    // 3. 末块过小并入前一块
    if chunks.len() > 1 {
        let last_len = chunks.last().map(|c| c.content.chars().count()).unwrap_or(0);
        if last_len < cfg.min_chars {
            let last = chunks.pop().expect("len > 1");
            let prev = chunks.last_mut().expect("len > 0");
            prev.content.push_str("\n\n");
            prev.content.push_str(&last.content);
            prev.char_end = last.char_end;
        }
    }

    for (i, c) in chunks.iter_mut().enumerate() {
        c.seq = i as i32;
    }
    chunks
}

// ── 内部工具 ──

fn is_atx_heading(line: &str) -> bool {
    let l = heading_level(line);
    l > 0
}

fn heading_level(line: &str) -> usize {
    let mut n = 0;
    let bytes = line.as_bytes();
    while n < bytes.len() && bytes[n] == b'#' {
        n += 1;
        if n > 6 {
            return 0;
        }
    }
    // ATX 语义：# 后必须跟空白（或标题行为空，如 "##" 后无内容也接受）
    if n == 0 {
        return 0;
    }
    let rest = &line[n..];
    if rest.is_empty() || rest.starts_with(' ') || rest.starts_with('\t') {
        return n;
    }
    0
}

fn split_lines_keepends(text: &str) -> Vec<&str> {
    text.split_inclusive('\n').collect()
}

fn char_slice(text: &str, start: usize, end: usize) -> String {
    text.chars().skip(start).take(end - start).collect()
}

fn push_section(
    out: &mut Vec<(Vec<String>, usize, usize)>,
    path: Vec<String>,
    start: usize,
    end: usize,
    text: &str,
) {
    // 空白 section 跳过
    if char_slice(text, start, end).trim().is_empty() {
        return;
    }
    out.push((path, start, end));
}

/// 段落边界细切：返回 (相对起点, 相对终点, 文本) 列表。
fn split_long(seg: &str, cfg: &ChunkerConfig) -> Vec<(usize, usize, String)> {
    let total = seg.chars().count();
    if total <= cfg.max_chars {
        return vec![(0, total, seg.to_string())];
    }

    // 段落切分（空行分隔）
    let mut paras: Vec<(usize, String)> = Vec::new();
    let mut cur = String::new();
    let mut cur_start = 0usize;
    let mut off = 0usize;
    for line in split_lines_keepends(seg) {
        let len = line.chars().count();
        if line.trim().is_empty() && !cur.trim().is_empty() {
            paras.push((cur_start, std::mem::take(&mut cur)));
            cur_start = off + len;
        } else if cur.is_empty() && !line.trim().is_empty() {
            cur_start = off;
        }
        cur.push_str(line);
        off += len;
    }
    if !cur.trim().is_empty() {
        paras.push((cur_start, cur));
    }

    // 段落聚组到 max_chars，单段超限时按行/句子硬切 + 重叠
    let mut out: Vec<(usize, usize, String)> = Vec::new();
    let mut buf = String::new();
    let mut buf_start = 0usize;
    let mut buf_end = 0usize;
    for (pstart, ptext) in paras {
        let plen = ptext.chars().count();
        if plen > cfg.max_chars {
            if !buf.trim().is_empty() {
                let content = std::mem::take(&mut buf);
                out.push((buf_start, buf_end, content));
                buf_start = buf_end;
            }
            for (rs, re, piece) in hard_split(&ptext, cfg) {
                out.push((pstart + rs, pstart + re, piece));
            }
            continue;
        }
        if buf.chars().count() + plen > cfg.max_chars && !buf.trim().is_empty() {
            let content = buf.clone();
            let (s, e) = (buf_start, buf_end);
            buf.clear();
            out.push((s, e, content));
            buf_start = pstart;
        } else if buf.is_empty() {
            buf_start = pstart;
        }
        buf.push_str(&ptext);
        buf_end = pstart + plen;
    }
    if !buf.trim().is_empty() {
        out.push((buf_start, buf_end, buf));
    }
    out
}

/// 单段超限硬切（按句子/行边界 + 重叠）。
fn hard_split(para: &str, cfg: &ChunkerConfig) -> Vec<(usize, usize, String)> {
    let chars: Vec<char> = para.chars().collect();
    let total = chars.len();
    let mut out = Vec::new();
    let mut start = 0usize;
    while start < total {
        let end = (start + cfg.max_chars).min(total);
        // 尽量对齐到最近的句子/行边界
        let mut cut = end;
        if end < total {
            let window: String = chars[start..end].iter().collect();
            if let Some(pos) = window.rfind(['。', '！', '？', '.', '\n']) {
                // pos 为匹配字符的起始字节；回退切点必须落在字符边界
                let matched_len = window[pos..].chars().next().map_or(1, |c| c.len_utf8());
                let adj = window[..pos].chars().count() + 1; // 含匹配字符本身
                if adj > cfg.max_chars / 2 {
                    cut = start + adj;
                }
            }
        }
        let piece: String = chars[start..cut].iter().collect();
        out.push((start, cut, piece));
        if cut >= total {
            break;
        }
        start = cut.saturating_sub(cfg.overlap_chars).max(start + 1);
    }
    out
}
