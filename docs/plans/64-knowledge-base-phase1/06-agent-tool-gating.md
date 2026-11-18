# 06 kb_search 工具与门禁装配

## `src/agent/tool/builtin/kb_search.rs`（新建）

- 持有 `Arc<KbService>` + `agent_id: i64` + 装配时已解析的 `allowed_kb_ids`（门禁第 1 层：只有非空白名单才注册本工具）。
- schema：`{ query: string(必填), top_k: int(可选, 默认 cfg.search_top_k) }`；不暴露 kb_id 参数——检索范围恒为装配时白名单（防模型越权）。
- call：`service.search_for_agent(tenant_id, agent_id, query, top_k)` → 输出 JSON 数组（document_title / heading_path / content / score / 引用坐标），供模型引用溯源。
- `builtin/mod.rs::register_builtin_tools` 不变（kb_search 由会话装配点条件注册，非全局内置）。

## 会话装配点 `src/agent/mod.rs` / `repl.rs`

- 持久化会话 `new_persistent` 解析出 `agent_id` 后：
```rust
if cfg.kb.enable {
    let service = shared::kb::build_service(cfg, db.clone()).await?;   // KbService + provider + stage
    let allowed = service.allowed_kb_ids(ctx.tenant_id(), agent_id).await.unwrap_or_default();
    if !allowed.is_empty() {
        registry.register(Arc::new(KbSearchTool::new(service, ctx.tenant_id(), agent_id)));
    }
}
```
- InMemory 会话不装配（无 agent 身份）。

## 门禁语义（契约级，写入 spec/agent-contract.md）

1. 未关联（或关联未启用）→ 工具不存在于该 agent 工具列表；
2. 检索服务层白名单校验，越权 Err + warn；
3. SQL 恒带 kb_id 白名单 + tenant_id 过滤；`enabled=false` 的 binding 不入白名单。
