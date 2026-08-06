# Agent 上下文管理——实现计划

> 依据 `docs/design/agent-context-management.md` v0.2

---

## 目标

建成上下文全生命周期管理：**热区滑动窗口（按 turn）+ 冷/温记忆注入 system_prompt + 工具输出截断**。

验证命令：
```bash
cargo test -p mas-rust -- unit::session:: --nocapture
cargo test -p mas-rust -- unit::loop_engine:: --nocapture
```

---

## 架构总览（最终文件结构）

```
src/agent/
├── mod.rs                        ← 引入 context 子模块
├── session.rs                    ← [改] +load_from_db, +enforce_window
├── loop_engine.rs                ← [改] 注入 ContextBuilder + OutputTruncator
│
├── context/                      ← [新] 上下文管理子模块
│   ├── mod.rs                    ← pub mod builder|injector|truncator
│   ├── builder.rs                ← ContextBuilder：动态组装 system_prompt
│   ├── memory_injector.rs        ← MemoryInjector：冷/温记忆加载+格式化
│   └── truncator.rs              ← OutputTruncator：工具输出截断+落盘

src/shared/
├── config/loader.rs              ← [改] AgentConfig +4 字段
└── schema/chat.rs                ← [不改] Message / ConversationHistory 已满足需求
```

---

## 步骤索引

| 步骤 | 文件 | 内容 | 依赖 |
|:---:|:---|:---|:---|
| 1 | [01-session-extension.md](./01-session-extension.md) | Session::load_from_db + enforce_window（按 turn） | 无 |
| 2 | [02-context-builder.md](./02-context-builder.md) | ContextBuilder 动态组装 system_prompt | 无 |
| 3 | [03-memory-injector.md](./03-memory-injector.md) | MemoryInjector 冷/温记忆加载 | 无 |
| 4 | [04-output-truncator.md](./04-output-truncator.md) | OutputTruncator 工具输出截断 | 无 |
| 5 | [05-loop-engine-integration.md](./05-loop-engine-integration.md) | LoopEngine 注入 + run_inner 改造 + 配置 | 1, 2, 3, 4 |

---

## 依赖关系图

```
          ┌─────────────┐
          │  步骤 1     │
          │  Session    │
          │  扩展        │
          └──────┬──────┘
                 │
    ┌────────────┼────────────┬────────────┐
    │            │            │            │
    ▼            ▼            ▼            ▼
┌───────┐  ┌───────┐  ┌───────┐  ┌───────────┐
│步骤 2 │  │步骤 3 │  │步骤 4 │  │ (可并行)    │
│Builder│  │Inject │  │Truncat│  │            │
└───┬───┘  └───┬───┘  └───┬───┘  └───────────┘
    │          │          │
    └──────────┼──────────┘
               │
               ▼
        ┌─────────────┐
        │  步骤 5     │
        │  LoopEngine │
        │  集成        │
        └─────────────┘
```

步骤 1 是步骤 5 的强依赖（LoopEngine 需要 `load_from_db` + `enforce_window` 方法）。
步骤 2/3/4 与步骤 1 无依赖，可并行开发；它们作为步骤 5 的注入组件。

---

## 约定

- 依赖方向：`agent → shared` 单向，不反向
- import：跨模块绝对路径 `use crate::shared::xxx`，模块内可用 `super::`
- 注释：中文
- 错误处理：`anyhow::Result<T>`，用 `?` 传播，不 `unwrap()`
- 配置：kebab-case `max-context-window` ↔ snake_case `max_context_window`
- DB 查询：走 `crate::shared::db::reader`，不直接操作 sea-orm
- 新增模块登记：`mod.rs` 中 `pub mod xxx` 显式声明
