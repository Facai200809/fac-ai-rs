# 步骤 3：OutputTruncator——工具输出截断 + 落盘

> 文件：`src/agent/context/truncator.rs`（新）
> 依赖：无

---

## 目标

单次工具调用输出超过阈值（默认 50KB）时自动截断：完整内容落盘到 session 隔离
workspace 的 `.mas/cache/tool-outputs/`，消息内保留首尾各半 + 相对路径占位符，
LLM 可通过 Read 工具按需读取。

> 截断时机：**StepEnd / checkpoint 组装期**（ADR-002 决策 1/4）——工具结果注入
> 上下文消息之前统一截断，截断产物只存在于内存消息中，持久化仍走 checkpoint 唯一写入口。

---

## 模块结构

```
src/agent/context/
├── mod.rs            ← [改] +pub mod truncator;
└── truncator.rs      ← OutputTruncator + TruncatedOutput
```

---

## 核心定义

```rust
// src/agent/context/truncator.rs

use std::path::{Path, PathBuf};

/// 工具输出截断器（参考 OpenCode `truncation.ts`：50KB 截断 + 占位符）
pub struct OutputTruncator {
    /// 最大输出字节数，默认 51200（50KB），0 表示不截断
    max_bytes: usize,
}

impl OutputTruncator {
    /// 创建截断器（步骤 6 由 ContextConfig.tool_output_max_bytes 构造）
    pub fn new(max_bytes: usize) -> Self { ... }

    /// 截断工具输出（同步文件 IO，截断不落盘仅当文件写入失败时降级为纯占位符）
    ///
    /// - `tool_name`：工具名（用于生成文件名）
    /// - `output`：工具返回的文本内容（`ToolResult.content`）
    /// - `workspace`：session 隔离 workspace 根目录（`session.workspace`，已由 ensure_workspace 创建）
    ///
    /// 行为：
    /// - `output.len() <= max_bytes` 或 `max_bytes == 0` → 原样返回（`was_truncated = false`）
    /// - 超限 → 保留前 half + 后 half（各 max_bytes/2），完整内容写入
    ///   `{workspace}/.mas/cache/tool-outputs/{tool_name}_{timestamp}.txt`，
    ///   文本注入**相对路径**占位符；文件写入失败 → 用"完整输出过长已丢弃"占位符降级（warn 日志）
    pub fn truncate(&self, tool_name: &str, output: &str, workspace: &Path) -> TruncatedOutput {
        // 1. 未超限 → TruncatedOutput::unchanged(output.to_string())
        // 2. half = max_bytes / 2；文件名 = format!("{tool_name}_{}.txt", base::now_millis())
        // 3. create_dir_all({workspace}/.mas/cache/tool-outputs/)（懒创建）
        // 4. 写完整 output 到文件；失败 → warn! 并返回降级占位符（不向上抛错，截断失败不阻断 loop）
        // 5. 截断文本 = output[..half] + 占位符段 + output[output.len()-half..]
        // 6. TruncatedOutput { text, full_output_path, relative_path, was_truncated: true }
        ...
    }
}

/// 截断后的工具输出
pub struct TruncatedOutput {
    /// 注入消息的文本内容（已截断 + 含占位符）
    pub text: String,
    /// 完整输出的 workspace 绝对路径（审计/调试用，不暴露给 LLM）
    pub full_output_path: Option<PathBuf>,
    /// 注入消息中的相对路径（Agent 可用 Read 工具读取），如 `.mas/cache/tool-outputs/search_xxx.txt`
    pub relative_path: Option<PathBuf>,
    /// 是否发生了截断
    pub was_truncated: bool,
}

impl TruncatedOutput {
    /// 构造未截断的实例
    pub fn unchanged(text: String) -> Self {
        Self { text, full_output_path: None, relative_path: None, was_truncated: false }
    }
}
```

占位符文本格式（相对路径，落在 workspace 沙箱内，Read 工具天然可读）：

```text
[前半部分...]

... {N} 字节已截断 ...
完整输出已保存至: .mas/cache/tool-outputs/{tool_name}_{timestamp}.txt
请使用 Read 工具按需读取该文件（支持 offset/limit），不要直接读取全部内容以节省上下文。

[后半部分...]
```

---

## 调用关系

```
LoopEngine.run_inner() 的 FEEDBACK 段（每轮，步骤 6 接线）
│
├─ dispatch_tools(...) → (tool_results, execs)
│
├─ for result in &tool_results:
│     ├─ output_truncator.truncate(&result.tool_name, &result.content, &session.workspace)
│     │     ├─ ≤ 阈值 → TruncatedOutput::unchanged
│     │     └─ > 阈值 → 落盘 {workspace}/.mas/cache/tool-outputs/{tool}_{ts}.txt
│     │                   text = 前 half + 占位符 + 后 half
│     ├─ Message::tool_result_with_content(&result.tool_use_id, truncated.text, result.is_error)
│     │     └─ .with_turn(turn as i32)                        ← 步骤 6：消息带 turn（窗口裁剪依据）
│     ├─ delta_messages.push((msg.clone(), Some(turn)))
│     └─ session.append(msg)                                  ← 内存注入截断后的文本
│
└─ persist_step(session, delta_messages, delta_execs, ...)    ← checkpoint 唯一写入口
      └─ 落盘的是"截断后"的消息文本（完整原文已在 workspace 文件内）
```

---

## 设计要点

1. **截断时机 = StepEnd/checkpoint 组装期**（ADR-002 决策 1）：截断发生在工具结果
   **注入上下文消息之前**，`delta_messages` 组装的是截断后文本；随后 `persist_step` 经
   checkpoint 单事务落盘。运行时主路径零散落写，符合 coding-rule §10.1。

2. **路径设计**：相对路径 `.mas/cache/tool-outputs/xxx.txt` 在 session 隔离 workspace
   （`{workspace_root}/conv-{conversation_id}/`）内，Read 工具沙箱可读；
   `full_output_path` 保留绝对路径仅供审计/调试，不注入 LLM 可见文本。

3. **首尾各半（half = max_bytes / 2）**：保留首部让 LLM 知道工具输出了什么，
   保留尾部让 LLM 看到最终结果；中间部分对推理价值最低。

4. **占位符提示策略**：必须同时告知 (1) 相对路径（LLM 可直接拼接 Read 调用）、
   (2) 不要全量读取（否则截断失效）。二者缺一即截断失效。

5. **落盘失败不阻断 loop**：截断属于上下文优化而非正确性依赖——文件写入失败时
   `warn!` 日志 + 降级为"完整输出过长已丢弃"占位符，循环继续；避免 IO 抖动导致 agent 中断。

6. **不引入 `raw_output` 字段**：v1 曾设计 `ToolResult.raw_output` 区分"工具原始输出"，
   但现有内置工具（read_file / web_fetch 等）已在自身层限制输出，`ToolResult.content`
   超阈值时直接截断即可；新增字段会侵入 schema 且收益不明，本期不做（复用优先原则）。

7. **纯内存模式同样落盘**：纯内存模式的 `session.workspace` 是 `tmp-{session_id}/` 临时目录
   （`ensure_workspace` 已创建），截断文件照常落盘，行为与持久化模式一致，省去分支。

---

## 测试（`src/test/unit/context.rs`）

- 未超限：`truncate` 原样返回，`was_truncated = false`，不创建文件
- 超限：文件生成于 `{workspace}/.mas/cache/tool-outputs/`，文本 = 前 half + 占位符 + 后 half，
  占位符含相对路径
- `max_bytes = 0`：不截断
- 文件写入失败（workspace 路径不可写）→ 降级占位符 + `was_truncated = true`
