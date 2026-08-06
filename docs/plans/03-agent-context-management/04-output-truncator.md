# 步骤 4：OutputTruncator——工具输出截断

> 文件：`src/agent/context/truncator.rs`（新）
> 依赖：无

---

## 目标

单次工具调用输出超过 50KB 时自动截断：完整内容落盘到 workspace 沙箱内的 `.mas/cache/tool-outputs/`，消息内保留首尾各 25KB + 相对路径占位符，LLM 可通过 Read 工具按需读取。

---

## 模块结构

```
src/agent/context/
├── mod.rs            ← +pub mod truncator;
└── truncator.rs      ← OutputTruncator + TruncatedOutput
```

---

## 核心定义

### 4.1 OutputTruncator

```rust
// src/agent/context/truncator.rs

use std::path::{Path, PathBuf};

/// 工具输出截断器
///
/// 参考 OpenCode `truncation.ts`（2000 行 / 50KB 截断 + 占位符）。
pub struct OutputTruncator {
    /// 最大输出字节数，默认 51200（50KB）
    max_bytes: usize,
}

impl OutputTruncator {
    /// 创建截断器
    ///
    /// - `max_bytes`: 截断阈值（字节数），0 表示不截断
    pub fn new(max_bytes: usize) -> Self {
        Self { max_bytes }
    }

    /// 截断工具输出
    ///
    /// - output.len() <= max_bytes 或 max_bytes == 0 → 原样返回（`was_truncated = false`）
    /// - output.len() >  max_bytes → 保留前 half + 后 half（各占 max_bytes / 2）
    ///                              完整内容写入 {workspace}/.mas/cache/tool-outputs/{tool_name}_{timestamp}.txt
    ///                              消息尾部注入**相对路径**占位符
    pub fn truncate(
        &self,
        tool_name: &str,
        output: &str,
        workspace: &Path,   // session.workspace，即隔离沙箱根目录
    ) -> TruncatedOutput {
        // 1. 若 output.len() <= max_bytes 或 max_bytes == 0 → 原样返回
        // 2. 计算 half = max_bytes / 2
        // 3. 生成文件名: {tool_name}_{timestamp}.txt
        // 4. 创建目录: {workspace}/.mas/cache/tool-outputs/
        // 5. 写入完整 output 到文件
        // 6. 截断文本: output[..half] + "\n\n... {N} 字节已截断 ...\n完整输出: .mas/cache/tool-outputs/{filename}\n请用 Read 工具按需读取（offset/limit）\n\n" + output[output.len()-half..]
        // 7. 返回 TruncatedOutput { text, full_output_path, relative_path, was_truncated: true }
        ...
    }
}
```

### 4.2 TruncatedOutput

```rust
/// 截断后的工具输出
pub struct TruncatedOutput {
    /// 注入消息的文本内容（已截断 + 含占位符）
    pub text: String,
    /// 完整输出的 workspace 绝对路径（DB 记录/审计用），Agent 不可见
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

---

## 调用关系

```
LoopEngine.run_inner() → dispatch_tools 后:

for result in tool_results {
    let truncated = output_truncator.truncate(
        &result.tool_name,
        &result.content,
        &session.workspace,    // 隔离 workspace 根目录
    );

    let msg = tool_result_to_message(&result, &truncated.text);
    session.append(msg);
    store.save_msg(&msg, ...);
}
```

工具结果处理链路：

```
Tool::call() 返回 ToolResult { content: "..." }
    │
    ▼
OutputTruncator::truncate(tool_name, content, workspace)
    │
    ├─ ≤ 50KB → TruncatedOutput { text: content, was_truncated: false }
    │
    └─ > 50KB → {
          创建 .mas/cache/tool-outputs/{tool}_{ts}.txt
          写入完整 output
          text: 前25KB + 占位符 + 后25KB
          relative_path: ".mas/cache/tool-outputs/{tool}_{ts}.txt"
          was_truncated: true
        }
    │
    ▼
TruncatedOutput.text → ContentBlock::ToolResult → Message → session.history
```

---

## 设计要点

1. **路径设计**：相对路径 `.mas/cache/tool-outputs/xxx.txt` 在 workspace 沙箱内，Agent 的 Read 工具天然可读。绝对路径（`full_output_path`）作为 struct 字段保留，供审计/调试时不暴露给 LLM。

2. **首尾各一半（half = max_bytes / 2）**：保留首部让 LLM 知道工具输出了什么，保留尾部让 LLM 看到最终结果。中间丢弃的部分最长，对推理价值最低。

3. **占位符中的提示策略**：必须明确告诉 LLM：(1) 文件路径（相对路径），(2) 不要直接读取全部内容以节省上下文，(3) 支持 offset/limit 分片读取。如果缺少第 (2) 条，LLM 可能直接用 Read 工具把完整文件读回上下文，截断就白做了。

4. **目录懒创建**：首次截断时才 `create_dir_all(.mas/cache/tool-outputs/)`，避免在 Session 初始化时无条件创建。大部分短对话不需要截断。

5. **纯内存模式降级**：无 workspace（纯内存模式）时，截断后不落盘，直接用 "完整输出过长已丢弃" 占位符替代文件路径提示。这对测试场景足够了。
