# 步骤 03：JSON 增量解析状态机

> **依赖**：无
> **新建文件**：`agent/provider/json_extractor.rs`
> **注册**：`agent/provider/mod.rs` 登记

## 目标

在可能不完整的 JSON 字符串（工具参数 delta 累积拼接而成）中，提取指定字段名的值。

与完整 JSON 解析的区别：JSON 可能只到达了一半，需要判断字段值是否已完整闭合，不完整则返回 None 继续等待。

## 接口

```rust
/// JSON 增量字段提取器
///
/// 从可能不完整的 JSON 字符串中提取指定字段的值。
/// 如果目标字段值未完整闭合（JSON 被截断），返回 None。
pub struct JsonFieldExtractor;

impl JsonFieldExtractor {
    /// 尝试从 buffer 中提取指定字段的字符串值
    ///
    /// - `buffer`：累积的 JSON 片段（可能不完整）
    /// - `field`：目标字段名（如 "type"、"filename"）
    /// - 返回：字段值（如果完整）；None 表示字段未出现或值未闭合
    pub fn extract_string(buffer: &str, field: &str) -> Option<String>;

    /// 尝试解析整个 buffer 为完整 JSON（用于 ToolEnd 时解压全部字段）
    ///
    /// - 返回：完整 JSON Value；None 表示 JSON 不完整或非法
    pub fn try_parse_full(buffer: &str) -> Option<serde_json::Value>;

    /// 提取指定字段值在 buffer 中的字节偏移结束位置（用于 stream_field 增量做差）
    ///
    /// - 返回：`(value_start, value_end)` 字节位置（用于提取增量 content）
    pub fn field_range(buffer: &str, field: &str) -> Option<(usize, usize)>;
}
```

## 状态机实现思路

### extract_string 的扫描逻辑

```
1. 找到 "fieldname":" 的模式
   - 在 buffer 中搜索 `"field":`（处理 fieldname 两侧的引号和冒号）
   - 如果找不到 → 字段不存在，返回 None

2. 从值开始位置捕获字符串内容
   - 值的起始引号 `"` 后开始
   - 逐字符扫描，处理转义：\" \\ \n \t \uXXXX 等
   - 遇到未转义的闭合 `"` → 字段值完整，返回内容
   - 到达 buffer 末尾仍未闭合 → 值不完整，返回 None

3. 非字符串值（数字/布尔/null）
   - 从值开始位置扫描，直到遇到 `,` `}` `]` 或空白
   - 到达 buffer 末尾 → 可能不完整，返回 None
```

### 边界情况

| 场景 | 处理 |
|------|------|
| 字段名跨 delta 边界 | 不可能（buffer 是累积的，每次从 buffer 开头完整扫描） |
| 字段值跨 delta 边界 | 值未闭合 → None，下次 buffer 更长时重试 |
| 转义字符跨边界 | 不存在此问题（buffer 是完整的累积串） |
| 嵌套 JSON 值 | stream_field 是字符串值，不处理嵌套对象 |
| buffer 为空 | None |
| buffer 不是合法 JSON | try_parse_full 返回 None；extract_string 按文本匹配，容错 |

### 预估代码量

- `extract_string`：约 60-80 行（含转义处理）
- `try_parse_full`：约 5 行（调用 serde_json::from_str）
- `field_range`：约 30 行（复用 extract_string 的扫描逻辑，返回偏移）
- 总计：约 100-120 行

## 伪代码

```rust
pub fn extract_string(buffer: &str, field: &str) -> Option<String> {
    // 构造搜索模式："field":
    let pattern = format!("\"{}\":", field);

    // 1. 找到字段位置
    let colon_pos = buffer.find(&pattern)?;
    let value_start = colon_pos + pattern.len();

    // 2. 跳过空白
    let mut pos = value_start;
    while pos < buffer.len() && buffer.as_bytes()[pos].is_ascii_whitespace() {
        pos += 1;
    }
    if pos >= buffer.len() {
        return None; // 到达末尾
    }

    // 3. 判断值类型
    let first_byte = buffer.as_bytes()[pos];
    if first_byte == b'"' {
        // 字符串值——扫描到闭合引号
        extract_quoted_string(&buffer[pos + 1..])
    } else {
        // 非字符串值（数字/布尔/null）——不支持，返回 None
        None
    }
}

/// 从字符串内容开始扫描，直到未转义的闭合引号
fn extract_quoted_string(s: &str) -> Option<String> {
    let mut result = String::new();
    let mut chars = s.chars();
    let mut escaped = false;

    for ch in chars {
        if escaped {
            match ch {
                '"' | '\\' | '/' => result.push(ch),
                'n' => result.push('\n'),
                't' => result.push('\t'),
                'r' => result.push('\r'),
                _ => result.push(ch), // 容错：未知转义按字面量
            }
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            return Some(result); // 闭合引号——值完整
        } else {
            result.push(ch);
        }
    }

    None // 到达末尾仍未闭合——值不完整
}
```

### 验证点
- 纯函数、无状态，可独立单测
- 不引入新依赖（只用 std + serde_json）
- 放在 `agent/provider/` 下（被 ArtifactProcessor 调用，不违反依赖方向）
