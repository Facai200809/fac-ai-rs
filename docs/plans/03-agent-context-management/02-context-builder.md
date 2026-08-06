# 步骤 2：ContextBuilder——动态组装 system_prompt

> 文件：`src/agent/context/mod.rs`（新）、`src/agent/context/builder.rs`（新）
> 依赖：无

---

## 目标

用 `ContextBuilder` 取代静态常量 `MASTER_SYSTEM_PROMPT`，在每轮 `run()` 前动态组装 system_prompt：base 角色定义 + 工具清单（自动生成）+ 冷/温记忆占位 + 任务锚点。

---

## 模块结构

```
src/agent/context/
├── mod.rs          ← pub mod builder;
└── builder.rs      ← ContextBuilder + _build_tool_section
```

---

## 核心定义

### 2.1 ContextBuilder

```rust
// src/agent/context/builder.rs

/// 上下文组装器——将 base_prompt + 工具清单 + 记忆 + 任务锚点拼接为完整 system_prompt
pub struct ContextBuilder {
    /// System prompt 模板（角色定义部分，原 MASTER_SYSTEM_PROMPT）
    base_prompt: String,
}

impl ContextBuilder {
    /// 创建组装器
    pub fn new(base_prompt: String) -> Self { ... }

    /// 组装完整 system_prompt
    ///
    /// 顺序（按优先级）：
    /// 1. base_prompt（角色定义）
    /// 2. 工具清单（从 &[ToolSpec] 自动生成）
    /// 3. 冷记忆段落（可选）
    /// 4. 温记忆段落（可选）
    /// 5. 任务锚点（可选，提醒 LLM 原始用户请求）
    pub fn build(
        &self,
        tool_specs: &[ToolSpec],
        cold_section: Option<&str>,
        warm_section: Option<&str>,
        task_anchor: Option<&str>,
    ) -> String {
        // let mut parts = vec![self.base_prompt.clone()];
        // let tool_section = _build_tool_section(tool_specs);
        // if !tool_section.is_empty() { parts.push(tool_section); }
        // if let Some(s) = cold_section { parts.push(s.to_string()); }
        // if let Some(s) = warm_section { parts.push(s.to_string()); }
        // if let Some(anchor) = task_anchor {
        //     parts.push(format!("## 当前任务\n\n用户要求你完成: \"{anchor}\"\n始终以此为目标。"));
        // }
        // parts.join("\n\n")
        ...
    }
}
```

### 2.2 工具清单生成（private helper）

```rust
/// 从 ToolSpec 列表自动生成工具清单文本
fn _build_tool_section(tools: &[ToolSpec]) -> String {
    // 格式:
    // ## 可用工具
    //
    // ### tool_name
    // 描述
    // 参数:
    //   param1 (必填): 描述
    //   param2 (选填): 描述
    ...
}
```

### 2.3 更新 agent/mod.rs

```rust
// src/agent/mod.rs

/// 上下文管理子模块（步骤 2-4）
pub mod context;

// MASTER_SYSTEM_PROMPT 保留作为 base_prompt 的默认值，
// ContextBuilder 初始化时传入：ContextBuilder::new(MASTER_SYSTEM_PROMPT.into())
```

---

## 调用关系

```
LoopEngine.run_inner()
│
├─ ContextBuilder::new(MASTER_SYSTEM_PROMPT)
│
├─ loop 前:
│     context_builder.build(&registry.tool_specs(), cold, warm, anchor)
│       ├─ _build_tool_section → 遍历 ToolSpec，生成 "## 可用工具\n..."
│       ├─ 拼接 cold_section / warm_section（来自 MemoryInjector）
│       ├─ 拼接 task_anchor
│       └─ → 完整 system_prompt 字符串
│
└─ session.set_system_prompt(&system_prompt)
```

---

## 设计要点

1. **base_prompt 保留 `MASTER_SYSTEM_PROMPT` 作为默认值**：不删除现有常量，ContextBuilder 构造函数接收 base_prompt 模板。调用方（`agent/mod.rs` run_loop）传入 `MASTER_SYSTEM_PROMPT.into()`。现有文本中的工具清单描述从 base_prompt 中移除（由 `_build_tool_section` 动态生成），角色定义和原则保留。

2. **冷/温记忆以 `Option<&str>` 传递，不做格式化**：ContextBuilder 只负责拼接，不负责格式化。格式化由 MemoryInjector（步骤 3）完成。ContextBuilder 是纯字符串组装器，无 DB 依赖、无记忆加载逻辑。

3. **`_build_tool_section` 是 private helper，不暴露**：工具清单的格式是 ContextBuilder 的内部约定，外部只需传 `&[ToolSpec]`。ToolSpec 来自 `ToolRegistry::tool_specs()`，已包含 name、description、parameters 等完整信息。

4. **任务锚点放在 system_prompt 尾部而非 messages 列表中**：system_prompt 在每条 LLM 请求中都完整发送，尾部位置让 LLM 在推理最末端仍能看到原始目标——对比注入到 user messages 中的做法，不容易被后续的 tool_result 淹没。
