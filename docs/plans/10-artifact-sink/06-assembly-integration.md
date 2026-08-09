# 步骤 06：装配集成

> **依赖**：步骤 02（rule reader）、步骤 05（ArtifactSink）
> **改动文件**：`agent/repl.rs`（或 `agent/mod.rs` 中 build_persistent_engine 装配处）

## 目标

持久化模式装配时，查询 tenant 的 artifact 规则，有规则则用 ArtifactSink 包装 RedisStreamSink。

## 装配流程

```
agent 启动（持久化模式）
    │
    ├── 构造 RedisStreamSink（与现状一致）
    │
    ├── 查规则：artifact_rule_reader::list_enabled_by_tenant(db, tenant_id)
    │
    ├── 规则列表为空
    │   └── RedisStreamSink 直接作为 sink 装配（零开销，与现状一致）
    │
    └── 规则列表非空
        ├── 构造：ArtifactSink::new(Arc::new(redis_sink), rules)
        └── ArtifactSink 作为 sink 装配（LoopEngine 持有，透明）
```

## 代码改动

**文件**：`src/agent/repl.rs` — 持久化模式装配处（约第 114-130 行）

当前代码：
```rust
let sink = Arc::new(RedisStreamSink::new(
    redis_pool,
    conversation_id,
    session.id.clone(),
));
```

改为：
```rust
let redis_sink = Arc::new(RedisStreamSink::new(
    redis_pool,
    conversation_id,
    session.id.clone(),
));

// 查询 artifact 规则，有规则则包装 ArtifactSink
let sink: Arc<dyn StreamEventSink> = match tenant_id {
    Some(tid) => {
        let rules = artifact_rule_reader::list_enabled_by_tenant(db, tid).await
            .unwrap_or_else(|e| {
                tracing::warn!(error = %e, "artifact 规则加载失败，跳过产物拦截");
                vec![]
            });
        if rules.is_empty() {
            redis_sink  // 无规则——直接用 RedisStreamSink（零开销）
        } else {
            tracing::info!(rule_count = rules.len(), "装配 ArtifactSink 产物拦截器");
            Arc::new(ArtifactSink::new(redis_sink, rules))
        }
    }
    None => redis_sink,  // 无 tenant_id——不装配
};
```

> **注意**：`build_persistent_engine`（如果存在）也需要同样改造。需检查 `agent/mod.rs` 或装配入口是否有第二个构造路径。

### 验证点
- LoopEngine 构造签名不变（接收 `Arc<dyn StreamEventSink>`）
- 纯内存模式（NoopSink）不加载规则，不装配 ArtifactSink
- 规则加载失败时 warn 但不阻断启动（降级为 RedisStreamSink）
- tenant_id 的获取方式需确认（从 session / conversation 表获取）
