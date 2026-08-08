# 实现计划 09：MCP 扩展层

> 依据：[ADR-009](../decisions/009-mcp-extension-layer.md) + [docs/design/mcp-扩展层-方案设计.md](../../design/mcp-扩展层-方案设计.md)
> 参考范式：[计划 08 Skill 扩展层](../plans/08-skill-extension/README.md)（管理路径同构）

---

## 目标

建成 MCP 扩展层：租户可经 `mas mcp` 命令注册外部 MCP server（`agent_mcp_servers` 表，增删改查），agent 会话**首 turn** 从 DB 拉取启用 server、经 Streamable HTTP 握手并拉取工具清单，把远程工具动态注册进 `ToolRegistry` 供 LoopEngine 调度。验证命令：`cargo test` + `cargo run -- mcp add/list` + `cargo run -- agent run "..."`。

## 架构总览

```
src/
├── migration/
│   └── m20260807_000004_agent_mcp_servers.rs   ← 建表（mod.rs 登记；000003 归 plan 08）
├── shared/
│   ├── schema/mcp.rs                           ← McpServerMeta + 枚举（纯数据，叶子）
│   └── models/agent.rs                         ← AgentMcpServer Entity（entity_base_with_tenant!）
├── agent/
│   ├── tool/registry.rs                        ← ToolRegistry（Arc<RwLock> 包装，供动态注册）
│   ├── loop_engine.rs                          ← 首 turn INIT 装配挂点
│   └── external/mcp/
│       ├── mod.rs                              ← 装配入口 load_and_register + McpRuntimeConfig
│       ├── store.rs                            ← 高层 CRUD（管理路径专用，落位 agent 层）
│       ├── client.rs                           ← rmcp Streamable HTTP 客户端封装（握手 + 工具拉取）
│       └── tool.rs                             ← McpTool：Tool trait 适配器
├── cli/
│   └── mcp.rs                                  ← mas mcp 子命令（list/add/remove/enable/disable/inspect）
└── test/unit/
    ├── mcp_store.rs                            ← store CRUD 用例
    └── mcp.rs                                  ← McpTool 适配 / 装配用例
```

## 步骤索引

| 步骤 | 文件 | 内容摘要 | 依赖 |
|------|------|----------|------|
| 1 | [01-config-and-schema.md](./01-config-and-schema.md) | 配置 `mcp-max-servers` + `McpServerMeta` 共享类型 + 认证枚举 | 无 |
| 2 | [02-db-table-and-store.md](./02-db-table-and-store.md) | 迁移建表 `agent_mcp_servers` + Entity + `agent/external/mcp/store.rs` CRUD + 密钥加密 | 1 |
| 3 | [03-rmcp-client.md](./03-rmcp-client.md) | Cargo 引入 rmcp + Streamable HTTP 客户端封装（握手 + auth header + tools/list） | 1 |
| 4 | [04-mcp-tool-adapter.md](./04-mcp-tool-adapter.md) | `McpTool` 实现 Tool trait（name/schema/call 转发 tools/call） | 3 |
| 5 | [05-loop-engine-integration.md](./05-loop-engine-integration.md) | `ToolRegistry` 改 Arc\<RwLock\> + LoopEngine 首 turn INIT 装配挂点 | 2, 4 |
| 6 | [06-cli-management.md](./06-cli-management.md) | `mas mcp` 子命令（list/add/remove/enable/disable/inspect）+ 信任确认 | 2, 3 |
| 7 | [07-contract-and-tests.md](./07-contract-and-tests.md) | spec 契约同步（database/migration）+ 测试归口 + 全量验收 | 5, 6 |

## 依赖关系图

```
01-config-and-schema
   ├──► 02-db-table-and-store ──┐
   └──► 03-rmcp-client ─────────┤
                                ├──► 05-loop-engine-integration ──┐
                04-mcp-tool-adapter（依赖 03）──►（并入 05 装配）───┤
                02 ──► 06-cli-management（依赖 03 握手测试）────────┤
                                                                   ▼
                                                              07-contract-and-tests

可并行：02 与 03 无相互依赖；04 与 06 无相互依赖。
```

## 约定

- **依赖方向**：`agent → shared`、`cli → agent/shared`、`migration → 无内部依赖`；高层业务 store（`agent/external/mcp/store.rs`）放应用层组合 entity + `shared::db` 泛型函数（mas-review 结论），`shared/db` 保持纯泛型 CRUD 红线不破。
- **import**：跨模块绝对路径 `use crate::shared::...`；`mod.rs` 登记新模块。
- **命名**：表 `agent_mcp_servers`、Entity `AgentMcpServer`、CLI `mas mcp`（对齐 `mas skill` 心智）；迁移编号 `m20260807_000004`（000003 归 plan 08 agent_skills）。
- **注释**：中文。
- **密钥**：`auth_secret` 一律密文落库（AES-256-GCM，主密钥取自配置），日志禁止打印明文。
- **运行时代码路径**：MCP 装配只发生在 `LoopEngine::run()` 首 turn INIT 阶段（持久化模式有 DB 时）；纯内存模式跳过。管理路径（CLI）与运行时主路径分离，LoopEngine 不写 server 表（checkpoint 红线不变）。
