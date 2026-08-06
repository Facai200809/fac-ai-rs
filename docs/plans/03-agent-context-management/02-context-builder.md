# 步骤 2：ContextBuilder——组装 system_prompt + 窗口裁剪

> 文件：`src/agent/context/builder.rs`（新）
> 依赖：[步骤 1](./01-context-module.md)（`MemoryInjection` 类型）

---

## 目标

实现 `ContextBuilder`：在 **BeforeInference 相位**（ADR-002 决策 1/2）把
`base_prompt + 工具清单 + 冷/温记忆 + 任务锚点` 组装为完整 system_prompt，
替换推理请求视图（`InferenceRequest.history`）中的 system 消息，并对视图做滑动窗口裁剪。

> 窗口裁剪逻辑从 `Session::enforce_window`（孤儿，步骤 4 删除）迁移为纯函数 `trim_to_window`，
> 作用于**推理请求视图**而非 Session 历史——Session 历史保持完整（checkpoint 恢复语义简单），
> LLM 请求严格受窗口控制。

---

## 模块结构

```
src/agent/context/
├── mod.rs            ← [改] +pub mod builder;
└── builder.rs        ← ContextBuilder + trim_to_window
```

---

## 核心定义

```rust
// src/agent/context/builder.rs

use crate::agent::hook::InferenceRequest;
use crate::agent::session::Session;
use crate::agent::tool::ToolSpec;
use crate::shared::schema::chat::{Message, MessageRole};
use super::memory_injector::MemoryInjection;

/// 上下文组装器——BeforeInference 相位处理器（非 HookEngine 注册项，由 LoopEngine 显式调用）
///
/// 职责（每轮推理前执行一次）：
/// 1. 组装完整 system_prompt（base + 工具清单 + 冷/温记忆 + 任务锚点）
/// 2. 替换推理请求视图中的 system 消息
/// 3. 对视图做滑动窗口裁剪（trim_to_window）
///
/// 纯字符串组装 + 视图裁剪，无 DB、无 async。
pub struct ContextBuilder {
    /// System prompt 模板（角色定义部分，原 MASTER_SYSTEM_PROMPT 精简版）
    base_prompt: String,
    /// 滑动窗口大小（热区保留的最大 turn 数）
    max_context_window: usize,
}

impl ContextBuilder {
    /// 创建组装器（步骤 6 由 ContextConfig 构造）
    pub fn new(base_prompt: String, max_context_window: usize) -> Self { ... }

    /// 对推理请求视图执行上下文组装（每轮推理前调用，步骤 6 接线）
    ///
    /// 修改 `req.history` / `req.tools`（与 BeforeInference hook 同语义，不触碰 Session）；
    /// 任务锚点取 `session.last_user_message()`（最近一条 user 消息）。
    pub fn apply(&self, session: &Session, req: &mut InferenceRequest, memory: &MemoryInjection) {
        // 1. 组装 system_prompt = base_prompt + 工具清单段 + 冷记忆段 + 温记忆段 + 任务锚点段
        //    let prompt = self.build_system_prompt(
        //        &req.tools, memory.cold_section.as_deref(),
        //        memory.warm_section.as_deref(), session.last_user_message(),
        //    );
        // 2. 替换 / 插入 req.history 首条 system 消息
        //    首条是 System → 原地替换；否则 insert(0, Message::system(prompt))
        // 3. 窗口裁剪：trim_to_window(&mut req.history.messages, self.max_context_window)
        ...
    }

    /// 组装完整 system_prompt（按优先级顺序拼接，段落间空行分隔）
    fn build_system_prompt(
        &self,
        tools: &[ToolSpec],
        cold_section: Option<&str>,
        warm_section: Option<&str>,
        task_anchor: &str,
    ) -> String {
        // let mut parts = vec![self.base_prompt.clone()];
        // let tool_section = build_tool_section(tools);
        // if !tool_section.is_empty() { parts.push(tool_section); }
        // if let Some(s) = cold_section { parts.push(s.to_string()); }
        // if let Some(s) = warm_section { parts.push(s.to_string()); }
        // if !task_anchor.is_empty() {
        //     parts.push(format!("## 当前任务\n\n用户要求你完成: \"{task_anchor}\"\n始终以此为目标。"));
        // }
        // parts.join("\n\n")
        ...
    }
}

/// 从 ToolSpec 列表生成工具清单文本（"## 可用工具" 段）
fn build_tool_section(tools: &[ToolSpec]) -> String {
    // 格式：
    // ## 可用工具
    //
    // ### {tool_name}
    // {description}
    // 参数:
    //   {param1} (必填): {描述}
    //   {param2} (选填): {描述}
    ...
}

/// 滑动窗口裁剪（纯函数）——保留 system + 最近 max_turns 个 distinct turn 的全部消息
///
/// 裁剪规则（从尾到头扫描）：
/// - `turn = Some(t)` 的消息：收集 distinct turn，收集满 max_turns 后遇到新 turn 停止
/// - `turn = None` 的消息：无条件保留（system 消息 / 本轮新注入的 user 输入，属于最新上下文）
/// - 首条 system 消息始终保留
pub(crate) fn trim_to_window(msgs: &mut Vec<Message>, max_turns: usize) {
    // 空历史 / max_turns == 0 → 直接返回（0 视为不裁剪）
    // 1. 从尾到头扫描，收集 distinct turn；None 消息不计数但视为"要保留"
    //    keep_from = 第一个需要保留的消息 index
    // 2. 首条是 System → 无条件保留（若 keep_from > 0）
    // 3. drain(..keep_from) 丢弃窗口外消息（仅内存视图，不影响 DB）
    ...
}
```

---

## 调用关系

```
LoopEngine.run_inner() 的 REASON 段（每轮，步骤 6 接线）
│
├─ let mut req = InferenceRequest { history: session.history.clone(), tools: registry.tool_specs() }
│
├─ context_builder.apply(&session, &mut req, &injection)
│     ├─ build_system_prompt(base + 工具清单 + 冷/温记忆 + 任务锚点)
│     ├─ 替换 req.history[0] system 消息
│     └─ trim_to_window(&mut req.history.messages, max_context_window)
│             ├─ 从尾到头收集 distinct turn
│             ├─ None 消息保留
│             └─ drain 窗口外消息（仅视图）
│
├─ hooks.run_before_inference(&hook_ctx, &mut req)   ← 既有 hook 仍可继续修改视图
│
└─ provider.chat_stream(&req.history, &req.tools, sink)
```

组装时机语义：**每轮推理前刷新**（ADR-002 决策 2）——工具结果回流后下一轮立即生效，
不再存在 v1"run 开头一次性组装"的过期上下文问题。

---

## 设计要点

1. **为何是显式调用而非注册为 Hook**：`Hook::before_inference` 只接收
   `(&HookContext, &mut InferenceRequest)`，拿不到 session（任务锚点）、registry（工具清单）、
   store（记忆）。ContextBuilder 需要三者，故由 LoopEngine 在 `run_before_inference` **之前**
   显式调用，仍属于 BeforeInference 相位（时机相同、可修改同一视图），不违反 coding-rule §10.4
   （该条约束的是 Hook 不得改写 Session，本组件也不触碰 Session 历史）。

2. **窗口裁剪作用于推理请求视图而非 Session 历史**：v1 的 `Session::enforce_window` 裁剪
   Session 内存历史，导致"内存状态 ≠ DB 状态"的维护负担；新方案视图裁剪后：
   - LLM 请求严格受窗口控制（token 不超限）
   - Session 历史保持完整，run 内语义清晰（checkpoint 恢复时由 `load_checkpoint` 重新截窗）
   - Session 不再承担上下文管理职责，职责回到 context 组件（ADR-002 决策 1 精神）

3. **`turn = None` 消息无条件保留**：system 消息（turn=None）必须保留；
   本轮新注入的 user 输入在 run() 追加时同样为 turn=None（下一轮推理才消耗），
   若被裁剪则用户输入丢失。裁剪只对 turn 有值的消息计数，None 消息保留且继续向前扫描。

4. **任务锚点放 system_prompt 尾部**（v1 设计保留）：system_prompt 每条请求完整发送，
   尾部位置让 LLM 在推理最末端仍能看到原始目标，不容易被后续 tool_result 淹没。

5. **工具清单从 base_prompt 剥离**：`MASTER_SYSTEM_PROMPT` 现有静态工具清单（"可用工具包括…"）
   在步骤 6 中精简为纯角色定义 + 原则，清单改由 `build_tool_section` 动态生成——
   新增/删除工具无需改 prompt 模板，注册表即真相源。

6. **`trim_to_window` 的 `max_turns == 0` 语义**：0 表示不裁剪（防御配置缺省），
   与 `SessionConfig.max_turns = 0`（无限制）的既有约定一致。

---

## 测试（`src/test/unit/context.rs`）

- `apply`：组装后的首条 system 消息包含 base + 工具清单 + 记忆段 + 任务锚点
- `apply`：无记忆（`MemoryInjection::default()`）时 system_prompt 不含记忆段
- `trim_to_window`：窗口内保留最近 N 个 distinct turn；None 消息（system/新 user 输入）保留
- `trim_to_window`：`max_turns = 0` 不裁剪；空历史不 panic
- `build_system_prompt`：段落顺序固定（base → 工具 → 冷记忆 → 温记忆 → 任务锚点）
