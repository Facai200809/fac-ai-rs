# 步骤 3：CLI 消费端适配

> 文件：`src/cli/repl.rs`、`src/test/unit/repl_stream.rs`
> 依赖：[步骤 1](./01-agui-wire-types.md)（AguiEvent / AguiEnvelope 类型）；与步骤 2 无依赖，可并行

---

## 目标

`StreamRenderer` 消费循环改为反序列化 AG-UI 事件（`AguiEnvelope`），`render_stream_event` 纯函数按 AG-UI 事件渲染。
**终端输出与改造前逐字符一致**——仅反序列化目标类型变化，渲染文本映射保持不变。

---

## 模块结构

```
src/cli/
└── repl.rs               ← 修改：import 换 AguiEnvelope；render_stream_event 重写；StreamRenderer 反序列化目标更换

src/test/unit/
└── repl_stream.rs        ← 修改：渲染单测按 AguiEvent 重构（期望值不变）
```

---

## 核心定义

```rust
// src/cli/repl.rs（仅列出变更点）

use crate::shared::schema::agui::{AguiEnvelope, AguiEvent};

/// 流式事件 → 终端渲染文本（按 AG-UI 事件渲染；思考灰、工具青、错误红）
///
/// 纯函数（可单测）：每类事件返回一段可打印文本，空串表示静默。
pub(crate) fn render_stream_event(event: &AguiEvent) -> String {
    match event {
        AguiEvent::RunStarted { .. } => String::new(),
        // RunFinished 不额外输出——最终结果由 chat 返回后统一展示，避免重复换行
        AguiEvent::RunFinished { .. } => String::new(),
        AguiEvent::RunError { message } => {
            format!("{ANSI_RED}[流错误] {message}{ANSI_RESET}\n")
        }
        AguiEvent::TextMessageStart { .. } => String::new(),
        AguiEvent::TextMessageContent { delta, .. } => delta.clone(),
        AguiEvent::TextMessageEnd { .. } => "\n".into(),
        AguiEvent::ReasoningMessageStart { .. } => format!("\n{ANSI_GRAY}[思考] "),
        AguiEvent::ReasoningMessageContent { delta, .. } => {
            format!("{ANSI_GRAY}{delta}{ANSI_RESET}")
        }
        AguiEvent::ReasoningMessageEnd { .. } => format!("{ANSI_RESET}\n"),
        AguiEvent::ToolCallStart { tool_call_name, .. } => {
            format!("\n{ANSI_CYAN}[工具] {tool_call_name}{ANSI_RESET} ")
        }
        AguiEvent::ToolCallArgs { delta, .. } => format!("{ANSI_CYAN}{delta}{ANSI_RESET}"),
        AguiEvent::ToolCallEnd { .. } => "\n".into(),
    }
}
```

渲染映射（与原行为对比）：

| AG-UI 事件 | 渲染 | 原行为 |
|------------|------|--------|
| `RUN_STARTED` | 静默 | 同 StreamStart |
| `TEXT_MESSAGE_START` | 静默 | 同 TextStart |
| `TEXT_MESSAGE_CONTENT` | 原样打印 delta | 同 TextDelta |
| `TEXT_MESSAGE_END` | 换行 | 同 TextEnd |
| `REASONING_MESSAGE_START` | `\n[思考] `（灰） | 同 ReasonStart |
| `REASONING_MESSAGE_CONTENT` | 灰色 delta | 同 ReasonDelta |
| `REASONING_MESSAGE_END` | 重置 + 换行 | 同 ReasonEnd |
| `TOOL_CALL_START` | `\n[工具] {name} `（青） | 同 ToolStart |
| `TOOL_CALL_ARGS` | 青色 delta | 同 ToolDelta |
| `TOOL_CALL_END` | 换行 | 同 ToolEnd |
| `RUN_FINISHED` | 静默 | 同 StreamEnd |
| `RUN_ERROR` | 红色 `[流错误] {message}` | 同 StreamError |

`StreamRenderer` 消费循环变更（`start` 内）：

```rust
// 原：let envelope: StreamEventEnvelope = serde_json::from_str(&payload)
// 改：
let envelope: AguiEnvelope = match serde_json::from_str(&payload) {
    Ok(e) => e,
    Err(e) => {
        tracing::warn!(error = %e, "流式事件解析失败");
        continue;
    }
};
let text = render_stream_event(&envelope.event);
if !text.is_empty() {
    print!("{text}");
    let _ = io::stdout().flush();
}
```

订阅逻辑（channel 名、订阅建立超时、drop abort）全部不变。

---

## 调用关系

```
redis pub/sub（agent:stream:{conv_id}）
   │ msg.get_payload() → JSON 字符串
   ▼
StreamRenderer 消费循环
   │ serde_json::from_str::<AguiEnvelope>（解析失败仅 warn，跳过）
   ▼
render_stream_event(&envelope.event) → 渲染文本（纯函数，单测直测）
   ▼
print! + stdout().flush()
```

---

## 设计要点

1. **为什么只改反序列化目标与渲染函数签名**：CLI 是本仓库唯一消费端（web-panel 仍是 Vue 脚手架），改动面收敛到 `repl.rs` 两处；渲染文本映射逐行对应原 `AgentStreamEvent` 行为，保证终端输出逐字符一致（设计文档 §5.2）。
2. **为什么 `render_stream_event` 收 `&AguiEvent` 而非 `&AguiEnvelope`**：渲染只关心事件语义，不关心扩展字段（sequence/sessionId/turn 为排障与排序用）；纯函数签名更窄，单测构造更简单。
3. **解析失败仅 warn 跳过**：与现状一致（原 `StreamEventEnvelope` 解析失败同样 warn continue）——改造期间双格式混发也能容错，但按计划为单步切换，不做双写兼容。
4. **`ToolCallStart` 渲染取 `tool_call_name`**：与原文案 `[工具] {tool_name}` 对齐；`toolCallId` 不在终端展示（协议字段仅供关联）。
5. **`RunFinished` 静默**：保留原 `StreamEnd` 语义——最终结果由 `chat` 返回后统一展示，避免重复换行（注释原样保留）。

---

## 验收

- `cargo test` 通过，`src/test/unit/repl_stream.rs` 更新后覆盖：
  - 各 AG-UI 事件渲染文本与旧期望逐字符一致（复用原断言值，仅换事件构造方式）
  - 静默事件：RUN_STARTED / TEXT_MESSAGE_START / RUN_FINISHED 返回空串
  - RUN_ERROR 红色 `[流错误] {message}\n`
  - round-trip：构造 `AguiEnvelope` JSON 字符串 → `from_str` → 渲染，与直接构造事件渲染一致
- `mas agent run "x" --conversation-id N` 终端输出与改造前一致（与步骤 6 集成验证合并执行）
