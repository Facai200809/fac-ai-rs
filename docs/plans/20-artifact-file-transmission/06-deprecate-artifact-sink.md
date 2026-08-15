# 步骤 6：ArtifactSink 旁路停用装配 + 旧机制废弃标记

> 文件：`src/agent/mod.rs`、`src/agent/repl.rs`、`src/agent/provider/artifact_sink.rs`、`src/agent/provider/artifact_processor.rs`、`src/agent/provider/json_extractor.rs`、`src/agent/provider/artifact_rule.rs`
> 依赖：无（可与其他步骤并行——只改装配点与文档标记，不动类型/迁移）
> 决策依据：ADR-028 决策 4（旧三段式产物事件与 ArtifactSink 旁路标记废弃——停用装配省旁路 channel send 与增量解析开销；代码与 `agent_artifact_rules` 表数据保留不删）、ADR-013（被取代的旧机制）

---

## 目标

停用旧产物机制（ADR-013）的运行时装配：agent 启动时不再用 `ArtifactSink` 装饰器包装 `RedisStreamSink`，省掉每次 emit 的旁路 channel send 与 JSON 增量解析开销（ADR-028 决策 4「扣性能」）；旧机制代码与 `agent_artifact_rules` 表数据**保留不删**，统一标记废弃，未来可回退。

---

## 模块结构

```
src/agent/
├── mod.rs          ← build_persistent_engine：移除 ArtifactSink 装配分支，直连 RedisStreamSink
├── repl.rs         ← AgentSession::new_persistent：同上
└── provider/
    ├── artifact_sink.rs        ← [DEPRECATED] 标记（ArtifactSink 结构体 + impl）
    ├── artifact_processor.rs   ← [DEPRECATED] 标记（ArtifactProcessor / 状态机）
    ├── json_extractor.rs       ← [DEPRECATED] 标记（JSON 增量解析器）
    └── artifact_rule.rs        ← [DEPRECATED] 标记（list_enabled_by_tenant）
```

---

## 核心定义

### 1. 装配移除（agent/mod.rs，现状 L190~L205）

```rust
// ── 现状（待移除）──
let sink: Arc<dyn provider::StreamEventSink> = {
    let rules = crate::agent::provider::artifact_rule::list_enabled_by_tenant(&db, ctx.tenant_id()).await
        .unwrap_or_else(|e| { tracing::warn!(...); vec![] });
    if rules.is_empty() { redis_sink } else {
        tracing::info!(rule_count = rules.len(), "装配 ArtifactSink 产物拦截器");
        Arc::new(provider::artifact_sink::ArtifactSink::new(redis_sink, rules))
    }
};

// ── 目标（ADR-028 决策 4：旁路停用）──
// 旧 ArtifactSink 三段式产物事件机制已废弃（ADR-028 取代 ADR-013），
// 不再按 tenant 规则装配旁路装饰器，直接使用 RedisStreamSink——省旁路 channel send
// 与增量解析开销；旧代码与 agent_artifact_rules 数据保留，未来可回退。
let sink: Arc<dyn provider::StreamEventSink> = redis_sink;
```

### 2. 装配移除（agent/repl.rs，现状 L122~L142）

同上：`new_persistent` 移除 artifact 规则查询与 `ArtifactSink::new` 分支，直连 `redis_sink`（worker 经 `AgentSession::new_persistent` 复用此路径，一并生效）。

### 3. 废弃标记（provider 四个模块）

```rust
//! //! 产物流拦截装饰器——ArtifactSink。
//! //!
//! //! ⚠️ [DEPRECATED（ADR-028，2026-08-16）]：三段式产物事件机制已被 ADR-028 取代——
//! //! 产物改走 media 路径 + 单发 artifact-file-written 事件。本模块与旁路**保留不删**
//! //! （可回退），但 agent 启动时不再装配（agent/mod.rs / repl.rs 直连 RedisStreamSink）。
//! //! `agent_artifact_rules` 表数据同样保留，不再消费。

// 公开类型/函数追加 #[deprecated] 属性（属性提示 + 文档双标记）：
#[deprecated = "ADR-028 已废弃三段式产物事件机制，代码保留供回退"]
pub struct ArtifactSink { ... }
```

> 覆盖范围：`ArtifactSink`（artifact_sink.rs）、`ArtifactProcessor`（artifact_processor.rs）、`JsonExtractor`（json_extractor.rs）、`ArtifactRule` 相关 reader（artifact_rule.rs）。`shared/schema/artifact.rs` 的 `ArtifactRule` DTO 属 shared 数据定义、`agent_artifact_rules` 表契约仍在（数据保留），**不加**废弃标记，仅 artifact_rule.rs 的加载入口标记。

### 4. 测试侧适配

`src/test/unit/artifact_processor.rs` / `json_extractor.rs` 仍直接使用被标记废弃的类型——测试文件顶部加 `#![allow(deprecated)]`（或逐项 `#[allow(deprecated)]`），测试保留（旧机制行为回归保护，ADR-013「保留可回退」的验证面）。

---

## 调用关系

```
build_persistent_engine / new_persistent
   ├─ 旧：list_enabled_by_tenant → ArtifactSink::new(redis_sink, rules)   ← 移除
   └─ 新：直连 RedisStreamSink（零旁路）
                                  │
                                  ▼
                    每次 emit：只走 redis 发布（不再 channel send + 增量解析）
```

---

## 设计要点

1. **停用装配而非删除代码**（ADR-028 决策 4 / ADR-013「代码与数据保留不删」）：`ArtifactSink` / `ArtifactProcessor` / `JsonExtractor` / `artifact_rule` 四个模块与 `agent_artifact_rules` 表全部保留——未来回退只需恢复装配分支。停用点只有两处装配代码（mod.rs / repl.rs），改动面最小、回退成本最低。

2. **性能收益来源明确**：旧装配下每次 `emit` 多一次非阻塞 `sender.send()` + 旁路 task 对每个 ToolStart/Delta/End 的跟踪与 JSON 增量解析（20 次阈值积累）。停用后 emit 直通 redis，旁路 task 不再 spawn——「扣性能」即这两个开销归零。规则查询（`list_enabled_by_tenant`）本身也省掉一次启动期 DB 读。

3. **废弃标记用「属性 + 文档」双标记而非只写注释**：`#[deprecated]` 属性让编译期可见（IDE / 编译器提示），模块级 `//!` 文档说明废弃原因与替代方案（ADR-028 单发事件 + media 路由）；测试保留但 `#![allow(deprecated)]` 豁免——测试是旧机制的行为回归保护，不是废弃代码的消费者。若实现阶段发现属性导致构建告警红线（项目无 deny(warnings)，预期无碍），退化为纯文档标记。

4. **shared 层 `ArtifactRule` 不加废弃标记**：该 DTO 是 `agent_artifact_rules` 表的数据契约，表与数据保留（可能被 gateway 侧规则管理 API 消费）；废弃的是**装配与解析链路**（agent 侧四个模块），不是数据定义。`agent-contract.md` 的废弃状态同步见步骤 8。

5. **worker 无独立改动**：worker 经 `AgentSession::new_persistent` 装配 sink，repl.rs 移除后 worker 自动生效；`worker/mod.rs` / `worker/job.rs` 零改动。
