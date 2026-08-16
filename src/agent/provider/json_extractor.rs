//! JSON 增量字段提取器。
//!
//! ⚠️ [DEPRECATED（ADR-028，2026-08-16）]：三段式产物事件机制已被 ADR-028 取代——
//! 产物改走 media 路径 + 单发 artifact-file-written 事件。本模块与旁路**保留不删**
//! （可回退），但 agent 启动时不再装配（agent/mod.rs / repl.rs 直连 RedisStreamSink）。
//! `agent_artifact_rules` 表数据同样保留，不再消费。
//!
//! 从可能不完整的 JSON 字符串（工具参数 delta 累积拼接而成）中提取指定字段值。
//! 与完整 JSON 解析的区别：JSON 可能只到达了一半，需要判断字段值是否已完整闭合，
//! 不完整则返回 None 继续等待更多 delta。
//!
//! 提供两种提取模式：
//! - [`JsonFieldExtractor::extract_string`]：仅返回已闭合的完整字段值（匹配条件校验用）
//! - [`JsonFieldExtractor::extract_partial_string`]：返回目前已累积的字段内容（流式增量输出用，
//!   即使引号尚未闭合也返回已有部分）
//!
//! 纯函数、无状态，可独立单测。不引入新依赖（只用 std + serde_json）。

// 本模块整体标记废弃（ADR-028），模块内部自引用豁免编译告警
#![allow(deprecated)]


/// JSON 增量字段提取器
///
/// ⚠️ [DEPRECATED（ADR-028）]：三段式产物事件机制已废弃，代码保留供回退，agent 启动时不再装配。
///
/// 从可能不完整的 JSON 字符串中提取指定字段的值。
#[deprecated = "ADR-028 已废弃三段式产物事件机制，代码保留供回退"]
pub struct JsonFieldExtractor;

impl JsonFieldExtractor {
    /// 尝试从 buffer 中提取指定字段的**完整**字符串值
    ///
    /// - `buffer`：累积的 JSON 片段（可能不完整）
    /// - `field`：目标字段名（如 "type"、"filename"）
    /// - 返回：字段值（如果闭合引号已到达）；None 表示字段未出现或值未闭合
    ///
    /// 用于匹配条件校验（args_match）——只有完整值才能做精确比对。
    pub fn extract_string(buffer: &str, field: &str) -> Option<String> {
        let s = Self::find_value_start(buffer, field)?;
        extract_quoted_string(s)
    }

    /// 提取指定字段目前已累积的字符串内容（**部分提取**）
    ///
    /// 与 [`extract_string`](Self::extract_string) 的区别：
    /// - 即使闭合引号尚未到达，也返回目前已累积解码的内容
    /// - 用于 Active 状态下的 stream_field 增量提取——content 字段在流式输出过程中
    ///   必然是未闭合的，但已累积的部分就是可输出的增量
    ///
    /// - 返回：`Some(value)` 如果字段已出现且起始引号已到达（值可能不完整）；
    ///   `None` 如果字段未出现或起始引号尚未到达
    pub fn extract_partial_string(buffer: &str, field: &str) -> Option<String> {
        let s = Self::find_value_start(buffer, field)?;
        extract_quoted_or_partial(s)
    }

    /// 定位字段值的起始位置（跳过 `"field":` 和空白，确认是字符串值）
    ///
    /// 返回从起始引号之后开始的子串引用。
    ///
    /// 注意：搜索模式 `"field":` 可能匹配到字段子串（如 `"type":` 匹配到
    /// `content_type` 字段内的 `type`）。为避免误匹配，检查匹配位置前一个
    /// 字符是否为 `{` 或 `,`（JSON 键的合法前导字符），跳过子串匹配。
    fn find_value_start<'a>(buffer: &'a str, field: &str) -> Option<&'a str> {
        let pattern = format!("\"{field}\":");
        let bytes = buffer.as_bytes();

        // 遍历所有匹配位置，找到第一个合法的（前面是 { 或 , 或空白）
        let mut search_from = 0;
        loop {
            let colon_pos = buffer[search_from..].find(&pattern)?;
            let abs_pos = search_from + colon_pos;

            // 检查匹配位置前一个非空白字符是否为 { 或 ,
            // （JSON 对象中键的前导字符）
            let is_valid_key = match find_prev_non_ws(bytes, abs_pos) {
                Some(b'{') | Some(b',') => true,
                _ => false,
            };

            if is_valid_key {
                let value_start = abs_pos + pattern.len();
                // 跳过空白
                let mut pos = value_start;
                while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
                    pos += 1;
                }
                if pos >= bytes.len() {
                    return None; // 到达末尾
                }
                // 只处理字符串值（双引号包裹）
                return if bytes[pos] == b'"' {
                    Some(&buffer[pos + 1..])
                } else {
                    None // 非字符串值
                };
            }

            search_from = abs_pos + 1;
        }
    }

    /// 尝试解析整个 buffer 为完整 JSON（用于 ToolEnd 时解压全部字段）
    ///
    /// - 返回：完整 JSON Value；None 表示 JSON 不完整或非法
    pub fn try_parse_full(buffer: &str) -> Option<serde_json::Value> {
        serde_json::from_str(buffer).ok()
    }
}

/// 从字符串内容开始扫描，直到未转义的闭合引号
///
/// 处理 JSON 转义序列：\" \\ \/ \n \t \r \uXXXX
/// 到达 buffer 末尾仍未遇到闭合引号 → 返回 None（值不完整）
fn extract_quoted_string(s: &str) -> Option<String> {
    let result = scan_string_content(s);
    if result.complete {
        Some(result.value)
    } else {
        None
    }
}

/// 从字符串内容开始扫描，返回目前已累积的内容（无论是否闭合）
///
/// 用于流式增量提取：即使闭合引号未到达，也返回已解码的部分内容。
fn extract_quoted_or_partial(s: &str) -> Option<String> {
    let result = scan_string_content(s);
    Some(result.value)
}

/// 字符串内容扫描结果
struct ScanResult {
    /// 已解码的内容（可能不完整）
    value: String,
    /// 是否遇到了闭合引号（true = 值完整）
    complete: bool,
}

/// 扫描 JSON 字符串内容，处理转义序列
///
/// 遇到未转义的闭合引号时停止并标记 complete = true。
/// 到达 buffer 末尾时返回已累积的内容，complete = false。
fn scan_string_content(s: &str) -> ScanResult {
    let mut result = String::new();
    let mut chars = s.chars().peekable();
    let mut escaped = false;

    while let Some(ch) = chars.next() {
        if escaped {
            match ch {
                '"' | '\\' | '/' => result.push(ch),
                'n' => result.push('\n'),
                't' => result.push('\t'),
                'r' => result.push('\r'),
                'u' => {
                    // \uXXXX：收集后续 4 个十六进制字符
                    let hex: String = (0..4).filter_map(|_| chars.next()).collect();
                    if let Ok(code) = u32::from_str_radix(&hex, 16) {
                        if let Some(c) = char::from_u32(code) {
                            result.push(c);
                        }
                    }
                    // 解析失败则跳过（容错）
                }
                _ => result.push(ch), // 容错：未知转义按字面量
            }
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            return ScanResult {
                value: result,
                complete: true,
            };
        } else {
            result.push(ch);
        }
    }

    // 到达末尾——如果 escaped == true 说明转义序列被截断，移除最后一个 `\`
    // （下次 delta 补全后会重新解析，容错处理）
    ScanResult {
        value: result,
        complete: false,
    }
}

/// 从 `pos - 1` 向前扫描，找到第一个非空白字节
///
/// 用于检查 JSON 键匹配位置前一个非空白字符是否为 `{` 或 `,`
/// （JSON 对象中键的合法前导字符），防止字段子串误匹配。
fn find_prev_non_ws(bytes: &[u8], pos: usize) -> Option<u8> {
    if pos == 0 {
        return None;
    }
    let mut i = pos - 1;
    while i > 0 && bytes[i].is_ascii_whitespace() {
        i -= 1;
    }
    // i == 0 时需额外检查 bytes[0]
    if bytes[i].is_ascii_whitespace() {
        None
    } else {
        Some(bytes[i])
    }
}
