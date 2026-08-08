# 步骤 7：契约同步 + 测试归口 + 全量验收

> 文件：`spec/database-contract.md`、`spec/migration-contract.md`、`src/test/unit/mod.rs`、`src/test/unit/mcp.rs`、`src/test/unit/mcp_store.rs`
> 依赖：[步骤 5](./05-loop-engine-integration.md)、[步骤 6](./06-cli-management.md)

---

## 目标

同步行为契约（新表/新迁移/新工具注册行为入 spec），补齐测试归口，跑通全量验证闭环——让 MCP 扩展层符合 coding-rule §12 契约同步红线与 test-rule 测试归口红线。

---

## 模块结构

```
spec/
├── database-contract.md    ← §5 表清单 + §6 索引清单补 agent_mcp_servers
└── migration-contract.md   ← §4 迁移清单补 m20260807_000004

src/test/unit/
├── mod.rs                  ← 登记 pub mod mcp; pub mod mcp_store;
├── mcp.rs                  ← schema 序列化 / McpTool 适配 / 装配 / CLI 校验用例
└── mcp_store.rs            ← store CRUD + 密钥加解密用例
```

---

## 核心定义

### spec/database-contract.md 追加

```markdown
### agent 模块表清单追加

| 表名 | 类型 | 业务字段 |
|------|------|----------|
| `agent_mcp_servers` | 多租户 | `name`, `description`, `endpoint`, `transport`, `auth_type`, `auth_secret`（加密）, `enabled`, `status`, `last_error`, `last_synced_at` |

### 索引清单追加（23 → 25 条）

| 表 | 索引列 |
|----|--------|
| `agent_mcp_servers` | `tenant_id`, `enabled`（复合） |
```

### spec/migration-contract.md 追加

```markdown
| m20260807_000004 | `m20260807_000004_agent_mcp_servers.rs` | 增量：`agent_mcp_servers` 建表（MCP server 元数据，ADR-009）+ 索引 |

### 增量迁移（m20260807_000004）

- `agent_mcp_servers` 新建表：多租户 MCP server 元数据（`name` / `description` / `endpoint` / `transport` / `auth_type` / `auth_secret` / `enabled` / `status` / `last_error` / `last_synced_at`），唯一约束 `(tenant_id, name, deleted_at)`
- 索引：`idx_agent_mcp_servers_tenant (tenant_id, enabled)`
- 与 `database-contract.md` §5/§6、ADR-009 保持一致
```

### 测试归口（test-rule §1/§2 红线）

| 文件 | 用例 |
|------|------|
| `src/test/unit/mcp_store.rs` | upsert（新增/幂等更新/密钥加密落库非明文）、list（enabled 过滤/软删过滤）、delete（软删 + 同名重建）、set_enabled、set_server_status、get_decrypted_secret 往返 |
| `src/test/unit/mcp.rs` | `McpServerMeta` 序列化往返；`McpTool` name/schema 直通与 call 映射（ok/error）；装配：mock server 注册成功、失败跳过、max-servers 截断、纯内存不装配；CLI 校验：非法 auth_type / secret 缺失 / transport 非法 |

---

## 调用关系

```
全量验证链：
cargo test --lib                    ← 全部单元测试（含新用例 + 既有回归）
cargo run -- migration              ← 迁移幂等（重复执行 no-op）
cargo run -- mcp add/list/inspect   ← 管理面冒烟
cargo run -- agent run "..."        ← 运行时端到端（mock server 工具被真实调用）
bash .agents/skills/mas-selfcheck/scripts/selfcheck.sh --fast   ← 契约自检（自动修补确定性清单）
```

---

## 设计要点

1. **契约同步是强制义务**：新表 + 新迁移登记 `spec/database-contract.md` / `spec/migration-contract.md`（coding-rule §12.1）；确定性缺失由 selfcheck 自动修补，行为描述（如"首 turn 装配"）经 `/mas-contract` 评估是否入 `agent-contract.md`——装配行为属于 agent 运行时对外行为，**MUST** 在 `spec/agent-contract.md` 补一段"MCP 工具装配"描述（首 turn、失败跳过、纯内存不装配），由 `/mas-contract` 执行。
2. **测试全部归口 `src/test/unit/`**：不内联业务源码（test-rule §1）；按功能点拆两个文件（store / 适配+装配），`mod.rs` 仅登记（test-rule §2）。
3. **mock MCP server 用于测试**：`test/unit/mcp.rs` 内嵌一个轻量 mock server（axum 起临时端口，响应 initialize / tools/list / tools/call 的 JSON-RPC 载荷）——不依赖外部网络，用例确定性可复现（对齐 test-rule §3 运行时边界用例归口）。
4. **迁移编号 m20260807_000004（mas-review 建议项修复）**：000003 已被 plan 08（agent_skills）声明占用，本计划固定使用 000004；若实现时 000003 仍未被 plan 08 落地，也**不得**抢占 000003——以本计划编号为准，编码时在 `migration/mod.rs` 列表末尾追加。
5. **无 API 契约变更**：本期无 gateway 路由变化（管理面走 CLI），`api-contract.md` / `auth-contract.md` 不更新——若后续 gateway 提供 MCP 管理 API 再补。

---

## 验收

- [ ] `cargo test --lib` 全绿（新用例 + 既有用例无回归）
- [ ] `cargo run -- migration` 幂等成功
- [ ] `cargo run -- mcp add/list/enable/disable/inspect/remove` 冒烟通过
- [ ] `cargo run -- agent run` 在配置了 mock server 时真实调用远端工具（日志可见工具执行）
- [ ] `bash .agents/skills/mas-selfcheck/scripts/selfcheck.sh --fast` 无契约缺失 WARN
- [ ] `spec/database-contract.md` / `spec/migration-contract.md` / `spec/agent-contract.md` 已同步
