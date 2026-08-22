# 步骤 06：MCP 绑定集装配

> 文件：`src/agent/external/mcp/mod.rs`（增绑定集入口）、`src/agent/loop_engine.rs`（首轮调用点适配）
> 依赖：[步骤 04](./04-agentdef-assembly-query.md)（拿到绑定 mcp 集）
> 契约：spec/agent-contract.md §12.2/§12.3（mcp 仅本租户、按绑定集）

---

## 目标

让 MCP 运行时装配从"按 tenant 全量"改为"按 agent 绑定集"。为 `load_and_register` 增加可选绑定过滤：调用方传入"本 run 应装配的 server 名清单"时，仅装配清单内 server；不传则维持现有 tenant 全量语义（兼容存量非 agent 绑定会话）。

---

## 模块结构

```
src/agent/external/mcp/mod.rs
   ├─ load_and_register(registry, db, tenant_id, cfg)        （现有，保留）
   ├─ load_and_register_for_agent(registry, db, cfg, bound: &[McpServerMeta])
   └─ assemble_server(...)                                    （复用，不改）
```

---

## 核心定义

```rust
/// 绑定集装配：仅装配 agent 绑定（resolve_def 已给出）的 server 清单
///
/// - 复用 assemble_server / 单点失败 / 状态回写逻辑；
/// - `bound` 由步骤 04 resolve_def().mcps 提供（已按绑定表还原，含端点/transport/认证类型）
/// - 解密密钥仍按 (tenant_id, name) 取（server 属本租户或平台，绑定已保证本租户可见）
pub async fn load_and_register_for_agent(
    registry: &ToolRegistry,
    db: &DatabaseConnection,
    cfg: &McpRuntimeConfig,
    bound: &[McpServerMeta],
) -> anyhow::Result<usize> {
    let servers = if cfg.max_servers > 0 && bound.len() > cfg.max_servers {
        tracing::warn!(total = bound.len(), limit = cfg.max_servers, "MCP server 数超限，截断");
        &bound[..cfg.max_servers]
    } else {
        &bound[..]
    };
    let mut total = 0usize;
    for meta in servers {
        // —— 与 load_and_register 相同的 密钥解密 + assemble_server + 状态回写 流程（复用私有 helper 或作参数化）——
        total += match assemble_bound(registry, db, cfg, meta).await { Ok(c) => c, Err(_) => 0 };
    }
    Ok(total)
}
// 注：为消除与 load_and_register 的重复，将"单 server 装配（含解密+握手+回写）"抽成
//    私有 async fn assemble_one(registry, db, cfg, meta) -> anyhow::Result<usize>，两入口共用。
```

---

## 调用关系

```
LoopEngine 首轮（步骤 07）
   ├─ 非 agent 绑定：load_and_register(registry, db, tenant_id, cfg)     (舍弃)
   └─ agent 绑定：resolve_def → def.mcps → load_and_register_for_agent(registry, db, cfg, &def.mcps)
```

---

## 设计要点

1. **抽公共 `assemble_one`**：绑定集装配复刻现有"解密→握手→注册→回写状态"的既有行为，避免两套平行逻辑（复用铁律）；仅入口从"按 tenant 拉列表"变为"消费传入清单"。
2. **绑定集已天然限本租户**：`resolve_def` 的 mcp 来自绑定表，而绑定在步骤 03 已强校验"仅本租户 + 拒绝 Global"，故此处无需再按 tenant 过滤 meta，只按 binding 消费。
3. **保留 tenant 全量入口不删**：存量对话无 `agent_id`（步骤 01 可空列），走既有 `load_and_register`，保证未绑定 agent 的会话行为不变（后向兼容）。
4. **max_servers 截断仍生效**：绑定集也可能超过上限，`max_servers=0` 谓不限制语义保持。

---

## 验收

- 绑定 agent→mcp 的对话：首轮只装配绑定清单，未绑定的同租户 server 不装配（不握手）。
- 未绑定 agent 的存量对话：行为与现状一致。
- `cargo test` 新增 mcp 绑定过滤单测通过。