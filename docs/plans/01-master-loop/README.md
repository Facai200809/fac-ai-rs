# 01 主智能体（Master Loop）实现计划

> 依据 [方案决策](../../design/master-loop-方案决策.md) 拆解。
> 本计划只覆盖 **Loop 内核 + 脚本运行时 + 基础工具集**，不包含 MCP / A2A / Skill 扩展层与多 agent 编排层（后续独立计划）。

---

## 目标

在 `src/agent/` 下建成一个可独立运行的 master loop：给定用户输入，agent 自主 reason → tool → feedback 循环，直到产出最终结果或触发预算/轮次熔断。

通过 `mas agent run "你的问题"` 验证完整闭环。

---

## 架构总览

> 目录组织原则：**用文件夹归类，拒绝散乱文件**。功能内聚的组件归入同一目录；
> 外部扩展（MCP/Skill/A2A）未来统一归入 `external/` 目录。

```
src/agent/
├── mod.rs                        ← 对外入口 + agent run 命令分发
├── loop_engine.rs                ← 步骤 6：状态机核心循环
├── session.rs                    ← 步骤 4：Session + 上下文 + 预算管理
│
├── provider/                     ← 步骤 5：LLM Provider 适配层
│   ├── mod.rs                    ←   对外出口：build_provider() + pub use
│   ├── trait.rs                  ←   LlmProvider trait + ProviderResponse + StopReason
│   └── genai.rs                  ←   GenaiProvider 实现（从现有 mod.rs 迁移）
│
├── tool/                         ← 工具子系统：执行接口 + 注册中心 + 内置工具
│   ├── mod.rs                    ←   模块出口 + pub use
│   ├── trait.rs                  ←   步骤 1：Tool trait + ToolContext + ToolSpec
│   ├── registry.rs               ←   步骤 2：ToolRegistry
│   └── builtin/                  ←   步骤 7~8：内置工具实现
│       ├── mod.rs                ←     统一注册函数 register_builtin_tools()
│       ├── script/               ←     步骤 7：run_script（Deno 沙箱）
│       │   ├── mod.rs            ←       ScriptTool：Tool trait 实现
│       │   ├── runner.rs         ←       DenoRunner：实际执行 Deno 进程
│       │   ├── validator.rs      ←       ScriptValidator：静态安全校验
│       │   └── allowlist.rs      ←       依赖白名单配置
│       ├── data.rs               ←     步骤 8：read_data / write_data
│       ├── http.rs               ←     步骤 8：http_request
│       ├── search.rs             ←     步骤 8：web_search / web_fetch
│       ├── memory.rs             ←     步骤 8：memory_read / memory_write
│       └── control.rs            ←     步骤 8：finish / ask_user
│
├── hook/                         ← 步骤 3：Hook 引擎（PreToolUse / PostToolUse）
│   ├── mod.rs                    ←   HookEngine 调度器 + 模块出口
│   ├── trait.rs                  ←   Hook trait + HookPoint + HookDecision + HookContext
│   ├── audit.rs                  ←   AuditHook（审计日志）
│   └── doom_loop.rs              ←   DoomLoopHook（死循环检测）
│
src/shared/db/
│   ├── agent_store.rs           ← 步骤 4：ConversationContext（agent 持久化高层函数）
│   │
│   ── 未来扩展（不在本计划范围）──
│   external/                     ← 外部接入统一归类
│   ├── mcp/                      ←   MCP 远程工具（多组件时建文件夹）
│   ├── skill/                    ←   Skill 扩展
│   └── a2a/                      ←   A2A 远程 agent
```

### 消息类型位置说明

消息领域类型（`ContentBlock` / `MessageRole` / `Message` / `ConversationHistory` /
`ToolResult` / `ToolCall`）已上提到 `shared/schema/chat.rs`，agent 和 gateway 两头复用。
计划中不再出现 `src/agent/message.rs`。

---

## 步骤索引

| 步骤 | 文档 | 内容 | 依赖 | 状态 |
|:----:|------|------|------|:----:|
| 1 | [01-core-types.md](./01-core-types.md) | Tool trait + ToolContext（消息类型已迁 shared/schema） | 无 | ✅ 已实现待迁 |
| 2 | [02-tool-registry.md](./02-tool-registry.md) | ToolRegistry 注册中心 | 步骤 1 | ✅ 已实现待迁 |
| 3 | [03-hook-engine.md](./03-hook-engine.md) | Hook 引擎（PreToolUse / PostToolUse） | 步骤 1 | ✅ 已实现待迁 |
| 4 | [04-session-context.md](./04-session-context.md) | Session + 数据模型改造 + agent_store 持久化 | 步骤 1 | ⬜ 需重构 |
| 5 | [05-provider-trait.md](./05-provider-trait.md) | Provider trait 抽象 + genai 封装改造 | 步骤 1 | ⬜ 待实现 |
| 6 | [06-loop-engine.md](./06-loop-engine.md) | LoopEngine 状态机核心循环 | 步骤 1~5 | ⬜ 待实现 |
| 7 | [07-script-runtime.md](./07-script-runtime.md) | run_script 工具 + Deno 沙箱 + 安全校验 | 步骤 1~2 | ⬜ 待实现 |
| 8 | [08-builtin-tools.md](./08-builtin-tools.md) | 基础内置工具集（数据/网络/检索/记忆/控制） | 步骤 1~2 | ⬜ 待实现 |
| 9 | [09-integration.md](./09-integration.md) | 集成验证：`agent run` 跑通完整 loop | 步骤 1~8 | ⬜ 待实现 |

---

## 依赖关系

```
步骤1 核心类型（Tool trait）
  ├──▶ 步骤2 Registry
  ├──▶ 步骤3 Hook
  ├──▶ 步骤4 Session
  └──▶ 步骤5 Provider trait
         │
         └──▶ 步骤6 LoopEngine ◀── 步骤2 + 步骤3 + 步骤4
                 │
                 ├──▶ 步骤7 脚本运行时
                 ├──▶ 步骤8 基础工具集
                 └──▶ 步骤9 集成验证
```

步骤 1~5 之间无强依赖，可并行开发；步骤 4 是数据模型改造的核心（agent_store + 数据库表扩展），步骤 6 是汇聚点，依赖前 5 步 + 步骤 4 的 ConversationContext；步骤 7~8 依赖 1~2，可与步骤 6 并行。

---

## 实现现状与迁移路径

> 步骤 1/2/3 的核心逻辑**已实现**（单文件形态），需在实现时迁移到本计划描述的目录结构。
> 步骤 4~9 为全新代码。

| 步骤 | 现状文件 | 目标结构 | 迁移动作 |
|:----:|---------|---------|----------|
| 1 | `src/agent/tool.rs`（Tool + ToolContext） | `src/agent/tool/trait.rs` | 拆为目录模块，ToolSpec 从 registry.rs 并入此文件 |
| 2 | `src/agent/registry.rs`（ToolSpec + ToolRegistry） | `src/agent/tool/registry.rs` | 整体移入 tool/ 下；ToolSpec 搬到 trait.rs |
| 3 | `src/agent/hook.rs`（全部内容） | `src/agent/hook/{mod,trait,audit,doom_loop}.rs` | 单文件拆 4 文件，mod.rs 做 re-export |

**迁移规则**：
1. 拆分后的 `mod.rs` 必须 `pub use` 重导出，保证外部访问路径不变（`crate::agent::tool::Tool` / `crate::agent::hook::HookEngine` 等）
2. `tool.rs` + `tool/` 子目录并存时，`tool.rs` 充当模块根（Rust 2018 风格），等价于 `tool/mod.rs`
3. 迁移后跑 `cargo check` 确认所有 import 路径仍合法

---

## 约定

- 所有模块挂在 `src/agent/` 下，依赖方向遵守 [ARCHITECTURE.md](../../ARCHITECTURE.md)：`agent → shared`
- 消息领域类型从 `shared::schema::chat` 引入：`use crate::shared::schema::chat::Message;`
- Tool trait 从 `agent::tool` 引入：`use crate::agent::tool::Tool;`
- 跨模块用绝对路径，模块内部才用 `super::`
- 错误统一 `anyhow::Result`，日志用 `tracing`
- 命名：类型 PascalCase，函数/变量 snake_case
- 注释中文，公开函数带 `///` 文档注释
