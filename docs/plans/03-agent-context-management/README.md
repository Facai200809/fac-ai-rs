# Agent 上下文管理——实现计划（v2，按 ADR-002 重构）

> 依据 `decisions/002-context-management-hooks.md`（ADR-002：上下文管理挂点设计）
> 重构自 v1 版（原 `docs/design/agent-context-management.md` v0.2 方案）。
> 本计划取代 v1 的"run 开头一次性组装 + Session 扩展"思路，落地为 **Hook 相位注入 + store 链路唯一化**。

---

## 目标

建成上下文全生命周期管理：**热区滑动窗口（按 turn）+ 冷/温记忆注入 + 工具输出截断**，
三组件作为运行时挂点体系接入 LoopEngine（ADR-002 决策 1）。

与 v1 的差异（ADR-002 核心决策落地）：

| 维度 | v1（旧） | v2（本计划） |
|:---|:---|:---|
| 上下文组装时机 | run 开头一次性组装 | **BeforeInference 相位每轮刷新** |
| 窗口裁剪归属 | Session 方法（enforce_window） | ContextBuilder 内纯函数（trim_to_window），作用于推理请求视图 |
| 记忆查询 | MemoryInjector 自建查询（持 DB 连接） | **查询下沉 store**（load_memories），MemoryInjector 仅格式化 |
| 历史加载 | Session::load_from_db（孤儿） | 废弃，统一走 store::load_checkpoint / load_recent_messages |
| 工具输出截断 | 散落 save_msg 旁直调 | **StepEnd 前统一截断**，写路径仍走 checkpoint 唯一入口 |
| 配置 | 无 | AgentConfig 三字段接入（max-context-window / max-warm-records / tool-output-max-bytes） |

验证命令：
```bash
cargo test -p mas -- unit::context:: --nocapture
cargo test -p mas -- unit::session:: --nocapture
cargo test -p mas -- unit::loop_engine:: --nocapture
cargo build -p mas
```

---

## 架构总览（最终文件结构）

```
src/agent/
├── mod.rs                        ← [改] +pub mod context; MASTER_SYSTEM_PROMPT 精简（去掉静态工具清单）
├── session.rs                    ← [改] 删 load_from_db / enforce_window / set_system_prompt（孤儿）
├── loop_engine.rs                ← [改] +ContextConfig 注入；run_inner 组装/截断；消息 with_turn
├── store.rs                      ← [改] +load_memories（冷/温记忆查询下沉）
│
├── context/                      ← [新] 上下文管理子模块
│   ├── mod.rs                    ← pub mod builder|memory_injector|truncator; ContextConfig
│   ├── builder.rs                ← ContextBuilder：组装 system_prompt + trim_to_window 窗口裁剪
│   ├── memory_injector.rs        ← MemoryInjector：冷/温记忆格式化（纯函数，无 DB）
│   └── truncator.rs              ← OutputTruncator：工具输出截断 + 落盘 + 占位符

src/shared/
├── config/loader.rs              ← [改] AgentConfig +3 字段
├── config/config.example.toml    ← [改] [agent] 段 +3 项
└── schema/chat.rs                ← [改] Message +tool_result_with_content 构造器（截断后注入用）
```

---

## 步骤索引

| 步骤 | 文件 | 内容 | 依赖 |
|:---:|:---|:---|:---|
| 1 | [01-context-module.md](./01-context-module.md) | context 子模块骨架 + ContextConfig + MemoryInjector 格式化器 | 无 |
| 2 | [02-context-builder.md](./02-context-builder.md) | ContextBuilder 组装 system_prompt + trim_to_window 窗口裁剪 | 1 |
| 3 | [03-output-truncator.md](./03-output-truncator.md) | OutputTruncator 截断 + 落盘 + 占位符 | 无 |
| 4 | [04-store-session-cleanup.md](./04-store-session-cleanup.md) | store::load_memories 记忆查询下沉 + Session 孤儿方法清理 | 无 |
| 5 | [05-configuration.md](./05-configuration.md) | AgentConfig 三字段 + 配置示例 + 校验（三处同步） | 无 |
| 6 | [06-loop-engine-integration.md](./06-loop-engine-integration.md) | LoopEngine 集成：组装/截断/with_turn + agent/mod.rs 接线 | 1,2,3,4,5 |

---

## 依赖关系图

```
          ┌─────────────┐   ┌─────────────┐   ┌─────────────┐
          │  步骤 1     │   │  步骤 3     │   │  步骤 4     │   ┌─────────────┐
          │  context 骨架│   │  Output     │   │  store 查询  │   │  步骤 5     │
          │  +Injector  │   │  Truncator  │   │  +孤儿清理   │   │  配置接入    │
          └──────┬──────┘   └─────────────┘   └─────────────┘   └─────────────┘
                 │               (可并行)          (可并行)          (可并行)
                 ▼
          ┌─────────────┐
          │  步骤 2     │
          │  Context    │
          │  Builder    │
          └──────┬──────┘
                 │
                 ▼
          ┌──────────────────────────────┐
          │  步骤 6：LoopEngine 集成（汇聚点）│
          └──────────────────────────────┘
```

步骤 1/3/4/5 互不依赖，可并行开发；步骤 2 依赖步骤 1 的 `MemoryInjection` 类型；
步骤 6 依赖全部前置，是唯一汇聚点。

---

## 约定

- 依赖方向：`agent → shared` 单向，不反向；context 子模块属 agent 层，可依赖 store / hook / provider / tool
- import：跨模块绝对路径 `use crate::shared::xxx`，模块内可用 `super::`
- 注释：中文
- 错误处理：`anyhow::Result<T>`，用 `?` 传播，不 `unwrap()`
- 配置：kebab-case `max-context-window` ↔ snake_case `max_context_window`
- **写路径红线**：运行时主路径一切持久化只经 `store.checkpoint()`（coding-rule §10.1），
  截断产物（含落盘文件路径）只存在于内存消息中，不散落 save_msg
- **加载链路红线**：会话/消息恢复统一走 `store::load_checkpoint`（内部 `load_recent_messages`），
  不新增 Session 内自建加载
- 新增模块登记：`mod.rs` 中 `pub mod xxx` 显式声明；测试归口 `src/test/unit/` 对应文件并登记 `mod.rs`
