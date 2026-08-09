# 步骤 04：ArtifactProcessor 跟踪状态机

> **依赖**：步骤 02（ArtifactRule DTO）、步骤 03（JsonFieldExtractor）
> **新建文件**：`agent/provider/artifact_processor.rs`
> **注册**：`agent/provider/mod.rs` 登记

## 目标

旁路消费者，在独立 tokio task 内串行运行。接收每个 `AgentStreamEvent`，按 DSL 规则匹配工具调用流，产出 `AgentStreamEvent::Custom` 事件列表。

## 状态机

```
TrackState:
  Pending  — tool_name 命中，等待 args 积累到阈值后校验
  Active   — args 匹配成功，已发 start，后续 delta 提取 stream_field
```

```
事件流转：

ToolStart { message_id, tool_name }
  → 检查 tool_name 是否在规则的 match.tool_name 集合中
    ├── 命中 → 创建 TrackContext { state: Pending }, 加入 tracker
    └── 未命中 → 忽略

ToolDelta { message_id, delta }
  → tracker 中有此 message_id？
    ├── Pending 状态：
    │     buffer += delta; delta_count += 1
    │     if delta_count >= THRESHOLD(20):
    │       → 遍历匹配该 tool_name 的规则
    │         对每条规则：extract_string(buffer, 各 args 键) → 比对值
    │         ├── 全部匹配 → 分配 artifact_id, 发 Custom(start), state = Active
    │         └── 无规则匹配 → 移出 tracker（匹配失败）
    │
    └── Active 状态：
          buffer += delta
          if rule.stream_field 存在:
            → 提取 stream_field 增量（buffer 中该字段的值长度 - last_stream_len）
            → 发 Custom(content)
            → 更新 last_stream_len

ToolEnd { message_id }
  → tracker 中有此 message_id？
    ├── Active → try_parse_full(buffer) → 解压完整 args → 发 Custom(end) → 移出 tracker
    └── Pending → 放弃（未匹配成功），移出 tracker

StreamStart / StreamEnd / StreamError / 其他事件
  → StreamEnd / StreamError → 清空 tracker（run 结束）
  → 其他事件 → 忽略（不影响产物跟踪）
```

## 数据结构

```rust
/// 规则匹配工具——从 tool_name 快速查找候选规则
struct RuleIndex {
    /// tool_name → 该 tool_name 下的规则列表
    by_tool_name: HashMap<String, Vec<CompiledRule>>,
}

/// 编译后的规则
struct CompiledRule {
    match_args: Vec<(String, String)>,  // (field_name, expected_value)
    event_prefix: String,
    stream_field: Option<String>,
}

/// 跟踪状态
struct TrackContext {
    state: TrackState,
    rule: CompiledRule,
    artifact_id: String,
    buffer: String,        // 累积的 args JSON 片段
    last_stream_len: usize,
    delta_count: usize,
}

enum TrackState {
    Pending,
    Active,
}
```

## 核心方法

```rust
impl ArtifactProcessor {
    pub fn new(rules: Vec<ArtifactRule>) -> Self {
        // 编译规则：ArtifactRule → CompiledRule，构建 RuleIndex
    }

    /// 处理一个事件，返回需要回注的 Custom 事件列表
    pub fn process(&mut self, event: &AgentStreamEvent) -> Vec<AgentStreamEvent> {
        match event {
            AgentStreamEvent::ToolStart { message_id, tool_name } => { ... }
            AgentStreamEvent::ToolDelta { message_id, delta } => { ... }
            AgentStreamEvent::ToolEnd { message_id } => { ... }
            AgentStreamEvent::StreamEnd | AgentStreamEvent::StreamError { .. } => {
                self.tracker.clear();
                vec![]
            }
            _ => vec![],
        }
    }
}
```

## 产物事件构造

```rust
// start 事件
fn make_start(rule: &CompiledRule, artifact_id: &str) -> AgentStreamEvent {
    AgentStreamEvent::Custom {
        event_type: format!("{}-start", rule.event_prefix),
        payload: json!({ "artifactId": artifact_id }),
    }
}

// content 事件
fn make_content(rule: &CompiledRule, artifact_id: &str, delta: &str) -> AgentStreamEvent {
    AgentStreamEvent::Custom {
        event_type: format!("{}-content", rule.event_prefix),
        payload: json!({ "artifactId": artifact_id, "delta": delta }),
    }
}

// end 事件——解压完整 args
fn make_end(rule: &CompiledRule, artifact_id: &str, full_args: Value) -> AgentStreamEvent {
    let mut payload = json!({ "artifactId": artifact_id });
    if let Some(obj) = full_args.as_object() {
        for (k, v) in obj {
            payload[k] = v.clone();
        }
    }
    AgentStreamEvent::Custom {
        event_type: format!("{}-end", rule.event_prefix),
        payload,
    }
}
```

## stream_field 增量提取

Active 状态下，每个 ToolDelta 到达时：

```rust
// buffer 累积后，提取 stream_field 的当前完整值
if let Some(current_value) = JsonFieldExtractor::extract_string(&ctx.buffer, stream_field) {
    let current_len = current_value.len();
    if current_len > ctx.last_stream_len {
        let delta = &current_value[ctx.last_stream_len..];
        // 注意字符边界安全（coding-rule: 字符串截断需保证字符边界安全）
        // 用 current_value.chars().skip(last_char_count).collect() 更安全
        ctx.last_stream_len = current_len;
        // 发 content 事件
    }
}
```

> **字符边界注意**（coding-rule: 字符串截断需保证字符边界安全）：
> `current_value[last_stream_len..]` 是字节切片，遇到多字节 UTF-8 字符（如中文）会 panic。
> 必须用 char_indices 或 chars().skip() 做字符级截断。

### 验证点
- `ArtifactProcessor` 持有 tracker，无锁（单 task 内独占）
- process 是 `&mut self`，保证状态安全
- 规则匹配失败时及时移出 tracker，不积累无用状态
