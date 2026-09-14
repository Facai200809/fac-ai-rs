# 实现计划 45：工具调用 comment 字段

> 依据：[ADR-045](../../decisions/045-tool-call-comment-field.md)
> 现状基线：`src/agent/tool/{trait.rs,registry.rs}`（ToolSpec / ToolRegistry::tool_specs）+ `src/agent/external/mcp/tool.rs`（McpTool 适配器）

---

## 目标

为所有工具（内置 / 技能 / MCP）的调用参数 schema 增加一个**可选** `comment` 字段，用于 AI 说明本次调用工具的意图 / 原因；豁免 `finish`、`ask_user`、`activate_skill` 三工具；MCP 工具在转发远端前默认剥离 `comment`（不透传），远端 schema 同名含 `comment` 参数则透传。验证命令：`cargo test` + `cargo run -- agent run "..."`（真实 run 中 LLM 生成的 tool_use 应含/不含 comment 符合预期）。

## 关键评审决策（已确认）

| 决策点 | 结论 |
|--------|------|
| 字段名 | 统一 `comment`，类型 `string`，**可选**（不加入 `required[]`） |
| 字段描述 | 「说明本次调用此工具的意图 / 原因（为什么需要调用，或为了完成什么具体操作）」 |
| 豁免集合 | `finish` / `ask_user` / `activate_skill`（意图自解释，不加 comment） |
| 注入点 | 集中注入：`ToolRegistry::tool_specs()` 构造 `ToolSpec` 时统一处理，覆盖内置 + 技能 + MCP |
| 幂等 | 若某工具 schema 已自带同名 `comment` 属性，**保留原语义**不覆盖 |
| MCP 透传 | `McpTool` 构造时按 `remote.schema["properties"]["comment"]` 计算 `forward_comment`；`call` 转发前提值剥离平台 comment 字段，仅当 `forward_comment` 为真时原样透传 |
| 提示词语义 | MCP 工具 description 保持 `[MCP: {server}] {remote.description}`，**不追加**平台 comment 说明文案 |

> **后续修订（2026-09-14）**：`comment` 由「可选」调整为**软必填**——字段描述改为声明「必填」并附反例约束
> （不留空、不写「执行工具」类空泛表述），仍**不进** `required[]`、执行层**不**校验、缺失**不**失败。
> 动因：可选措辞使模型普遍不填该字段。本计划正文保留当时口径，最新口径以
> [ADR-045 修订记录](../../decisions/045-tool-call-comment-field.md) 与 `spec/agent-contract.md` 为准。

## 架构总览

```
src/agent/tool/
├── trait.rs                      ← 新增 comment 字段常量 + 豁免集合 + 注入 helper `inject_comment`
├── registry.rs                   ← `tool_specs()` 构造 ToolSpec 时调用 inject_comment
└── mod.rs                        ←（不变，仅登记，可选重导出 helper）

src/agent/external/mcp/
└── tool.rs                       ← McpTool 增 `forward_comment` 字段；call 转发前剥离/透传 comment

src/test/unit/
├── tool_registry.rs              ← 更新 tool_specs schema 断言 + 新增豁免/幂等用例
└── mcp.rs                        ←（如含 schema 全等断言则更新；新增 McpTool 剥离/透传用例）

spec/agent-contract.md            ← §3 Tool 系统 新增 comment 字段契约
```

## 步骤索引

| 步骤 | 文件 | 内容摘要 | 依赖 |
|------|------|----------|------|
| 1 | [01-comment-helper.md](./01-comment-helper.md) | 定义 `COMMENT_FIELD` 常量 + 豁免集合 + `inject_comment(schema, name)` helper（trait.rs） | 无 |
| 2 | [02-registry-injection.md](./02-registry-injection.md) | `tool_specs()` 构造 ToolSpec 时调用 `inject_comment` | 1 |
| 3 | [03-mcp-tool-forwarding.md](./03-mcp-tool-forwarding.md) | `McpTool` 增 `forward_comment` + call 转发前剥离/透传 | 1 |
| 4 | [04-tests.md](./04-tests.md) | 更新既有 schema 全等断言 + 新增注入/豁免/幂等/MCP 剥离透传用例 | 2, 3 |
| 5 | [05-contract-sync.md](./05-contract-sync.md) | 同步 `spec/agent-contract.md` §3 工具系统 comment 契约 | 全部 |

## 依赖关系图

```
01-comment-helper
   ├──► 02-registry-injection ──► 04-tests ──► 05-contract-sync（收口）
   └──► 03-mcp-tool-forwarding ──┘
可并行：02 与 03 均只依赖 01，可并行开发；04 依赖 02 与 03。
```

## 约定

- **依赖方向**：`agent → shared`，不越层；helper 放 `agent/tool/trait.rs`（进程内工具语义），不落 shared。
- **import**：跨模块绝对路径 `use crate::agent::tool::...`；helper 经 `tool/mod.rs` 可见。
- **复用**：直接扩充既有 `ToolSpec` / `ToolRegistry::tool_specs` / `McpTool`，不新建平行类型（遵守 facai-plan 复用优先）。
- **兼容**：内置 / 技能工具 `call` 按名取参天然忽略多余字段，零改动；`comment` 为可选，前端 / 下游不受 required 约束。
- **行为**：comment 随 `args` 一并进入工具审计（`ToolExecRecord.args`），无需额外持久化字段。
- **注释**：中文。