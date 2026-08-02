# 01 主智能体（Master Loop）实现计划

> 依据 [方案决策](../../design/master-loop-方案决策.md) 拆解。
> 本计划只覆盖 **Loop 内核 + 脚本运行时 + 基础工具集**，不包含 MCP / A2A / Skill 扩展层与多 agent 编排层（后续独立计划）。

---

## 目标

在 `src/agent/` 下建成一个可独立运行的 master loop：给定用户输入，agent 自主 reason → tool → feedback 循环，直到产出最终结果或触发预算/轮次熔断。

通过 `mas agent run "你的问题"` 验证完整闭环。

---

## 架构总览

```
src/agent/
├── mod.rs                  ← 对外入口 + agent run 命令分发
├── provider/               ← LLM Provider 适配层（已有，需重构为 trait）
│   └── mod.rs
│
├── loop_engine.rs          ← 步骤6：状态机核心循环
├── tool.rs                 ← 步骤1：Tool trait + ToolResult + ContentBlock
├── registry.rs             ← 步骤2：ToolRegistry
├── hook.rs                 ← 步骤3：PreToolUse/PostToolUse hook
├── session.rs              ← 步骤4：Session + 上下文 + 预算管理
├── message.rs              ← 步骤1：消息类型定义
│
├── tools/                  ← 步骤7~8：内置工具实现
│   ├── mod.rs              ← 工具模块登记
│   ├── script.rs           ← 步骤7：run_script（Deno 沙箱）
│   ├── data.rs             ← read_data / write_data
│   ├── http.rs             ← http_request
│   ├── search.rs           ← web_search / web_fetch
│   ├── memory.rs           ← memory_read / memory_write
│   └── control.rs          ← finish / ask_user
```

---

## 步骤索引

| 步骤 | 文档 | 内容 | 依赖 |
|:----:|------|------|------|
| 1 | [01-core-types.md](./01-core-types.md) | 核心数据结构：Tool trait、ToolResult、ContentBlock、Message | 无 |
| 2 | [02-tool-registry.md](./02-tool-registry.md) | ToolRegistry 注册中心 | 步骤 1 |
| 3 | [03-hook-engine.md](./03-hook-engine.md) | Hook 引擎（PreToolUse / PostToolUse） | 步骤 1 |
| 4 | [04-session-context.md](./04-session-context.md) | Session 管理 + 上下文 + 预算 | 步骤 1 |
| 5 | [05-provider-trait.md](./05-provider-trait.md) | Provider trait 抽象 + genai 封装改造 | 步骤 1 |
| 6 | [06-loop-engine.md](./06-loop-engine.md) | LoopEngine 状态机核心循环 | 步骤 1~5 |
| 7 | [07-script-runtime.md](./07-script-runtime.md) | run_script 工具 + Deno 沙箱 + 安全校验 | 步骤 1~2 |
| 8 | [08-builtin-tools.md](./08-builtin-tools.md) | 基础内置工具集（数据/网络/检索/记忆/控制） | 步骤 1~2 |
| 9 | [09-integration.md](./09-integration.md) | 集成验证：`agent run` 跑通完整 loop | 步骤 1~8 |

---

## 依赖关系

```
步骤1 核心类型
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

步骤 1~5 之间无强依赖，可并行开发；步骤 6 是汇聚点，依赖前 5 步；步骤 7~8 依赖 1~2，可与步骤 6 并行。

---

## 约定

- 所有模块挂在 `src/agent/` 下，依赖方向遵守 [ARCHITECTURE.md](../../ARCHITECTURE.md)：`agent → shared`
- 跨模块用绝对路径 `use crate::agent::tool::Tool;`
- 错误统一 `anyhow::Result`，日志用 `tracing`
- 命名：类型 PascalCase，函数/变量 snake_case
- 注释中文，公开函数带 `///` 文档注释
