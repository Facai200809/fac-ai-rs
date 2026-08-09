# 步骤 01：Wire 层类型扩展

> **依赖**：无
> **改动文件**：`shared/schema/agui.rs`、`shared/schema/stream.rs`、`agent/provider/stream_sink.rs`

## 1. AguiEvent 新增 Raw 变体

**文件**：`src/shared/schema/agui.rs`

`AguiEvent` 枚举新增 `Raw` 变体，对应 AG-UI 官方 `RAW` 事件类型：

```rust
// AguiEvent 枚举内新增
/// 透传外部/自定义事件（对应 AG-UI RAW；ArtifactSink 产物事件走此变体）
Raw {
    /// 事件载荷（自由 JSON，包含自定义 type 字段）
    event: serde_json::Value,
    /// 来源标识（ArtifactSink 固定 "artifact"）
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<String>,
},
```

序列化结果示例：
```json
{"type":"RAW","event":{"type":"artifact-class-plan-start","artifactId":"..."},"source":"artifact"}
```

### 验证点
- `#[serde(tag = "type", rename_all = "SCREAMING_SNAKE_CASE")]` 已在枚举上，`Raw` 自动序列化为 `"RAW"`
- `rename_all_fields = "camelCase"` 对 Raw 的 `event` / `source` 字段生效（它们本身已是小写，无影响）
- `event` 字段是 `serde_json::Value`，不限制结构，承载 ArtifactSink 的自定义事件

## 2. AgentStreamEvent 新增 Custom 变体

**文件**：`src/shared/schema/stream.rs`

```rust
// AgentStreamEvent 枚举末尾新增
/// 自定义产物事件（ArtifactSink 产出，翻译为 AG-UI RAW）
///
/// source 固定为 "artifact"（本链路专用，不做自定义）。
Custom {
    /// 自定义事件 type（如 "artifact-class-plan-start"）
    event_type: String,
    /// 事件载荷（start 带 artifact_id；content 带 artifact_id + delta；end 带完整 args）
    payload: serde_json::Value,
},
```

### 注意
- `Custom` 变体的 `serde` tag 序列化为 `custom`（snake_case），但它不上 wire——它只在内部流转
- 到达 `on_event` 时被翻译为 `AguiEvent::Raw`，wire 上的 type 是 `"RAW"`

## 3. on_event 新增 Custom → Raw 翻译分支

**文件**：`src/agent/provider/stream_sink.rs` — `RunState::on_event` 方法

在 match 分支末尾新增：

```rust
AgentStreamEvent::Custom { event_type, payload } => {
    // 构造 RAW 事件的 event 对象：合并 type + payload 字段
    let mut event = serde_json::json!({ "type": event_type });
    if let Some(obj) = payload.as_object() {
        for (k, v) in obj {
            event[k] = v.clone();
        }
    }
    vec![wrap(AguiEvent::Raw {
        event,
        source: Some("artifact".into()),
    })]
}
```

### 翻译逻辑
- `event_type`（如 `"artifact-class-plan-start"`）放进 `event.type`
- `payload` 的字段（artifact_id / delta / filename / content 等）合并进 `event`
- `source` 写死 `"artifact"`

### 验证点
- 此分支不影响现有 12 个翻译分支（append-only）
- `wrap` 闭包复用，sequence/sessionId/turn 自动填充
