# 步骤 2：Gateway /chat 扩展——入队清除 + 未收口 job 拦截

> 文件：`src/gateway/mod.rs`（AppState 扩展）、`src/gateway/handler/business/chat.rs`（扩展）、`src/shared/models/agent.rs`（复用，零改动）
> 依赖：[步骤 1](./01-shared-cancel-primitives.md)（clear_cancel_flag / cancel_key）

---

## 目标

在现行 `POST /chat`（SSE 响应形态不变，ADR-026 接口改造不属本计划）上落地 ADR-025 决策 8（入队清除——残留误杀根治）与决策 9（准入扩展——未收口 job 拦截 422，双提交闭合），并新增网关侧共享判定 `has_unclosed_job`（供本步骤与步骤 3 的 `/chat/stop` 共用同一查询点）。

---

## 模块结构

```
src/gateway/
├── mod.rs                          ← 扩展：AppState 增 redis_pool 字段（run() 内 create_pool 注入）
├── handler/business/chat.rs        ← 扩展：has_unclosed_job + chat_run 状态校验扩展 + 入队清除
└── error.rs                        ← 复用：ApiError::Validation（已映射 422，零改动）
```

---

## 核心定义

```rust
// src/gateway/mod.rs（AppState 扩展）
pub struct AppState {
    pub db: sea_orm::DatabaseConnection,
    pub jwt_secret: String,
    pub jwt_exp_hours: i64,
    pub redis_url: String,
    /// Redis 连接池（取消标志读写 / SSE 桥共用同一 Redis；启动时 create_pool 注入一次）
    pub redis_pool: deadpool_redis::Pool,
    pub skills_dir: String,
    pub mcp_secret_key: Option<String>,
    pub tool_timeout_secs: u64,
}

// run() 内：
let redis_pool = crate::shared::redis::connector::create_pool(&cfg.redis)?;
```

```rust
// src/gateway/handler/business/chat.rs（新增辅助函数）

/// 判定会话是否存在未收口 job（pending / claimed，含 run 执行中）
///
/// 与 /chat/stop 写标志共用同一查询点（ADR-025 决策 9：「同一查询点、同一语义——
/// 一个会话同一时刻至多一个未收口 run」）。软删行不参与。
pub(crate) async fn has_unclosed_job(
    db: &sea_orm::DatabaseConnection,
    conversation_id: i64,
) -> anyhow::Result<bool> {
    // run_job::Entity::find()
    //     .filter(run_job::Column::ConversationId.eq(conversation_id))
    //     .filter(run_job::Column::Status.is_in(["pending", "claimed"]))
    //     .filter(run_job::Column::DeletedAt.is_null())
    //     .count(db)
    //     .map(|n| n > 0)
    //     .map_err(Into::into)
    ...
}
```

```rust
// src/gateway/handler/business/chat.rs（chat_run 扩展后的流程骨架）

pub async fn chat_run(
    State(state): State<AppState>,
    auth: axum::Extension<AuthUser>,
    Json(input): Json<RunAgentInput>,
) -> Result<Response, ApiError> {
    // 1. threadId 解析 → conversation_id（既有）
    // 2. 归属校验 tenant + user（既有）
    // 3. job_type 判定 run / resume（既有）
    // 4. 状态校验（扩展）：
    //    a. "running" → Validation 422（既有，消息不变）
    //    b. "waiting" + run → Validation 422（既有，消息不变）
    //    c. 【新增 决策 9】has_unclosed_job(&state.db, conversation_id).await?
    //        为 true → Err(ApiError::Validation("会话存在未收口 job（上一条消息仍在处理中），请稍后再试".into()))
    //        覆盖 pending/claimed 窗口（conversation.status 尚未置 running，a/b 放行处）
    // 5. 【新增 决策 8】入队清除：clear_cancel_flag(&state.redis_pool, conversation_id).await?
    //    —— 仅到达此处（校验全通过、job 确定入队）才清除；失败 → Err(Internal) 拒绝入队（保决策 5 论断）
    // 6. 写入 agent_run_jobs（既有）
    // 7. 返回 SSE 流（既有，形态不变）
    ...
}
```

---

## 调用关系

```
POST /chat（前端）
   │
   ▼
chat_run handler
   ├─► conversation 归属校验（既有）
   ├─► 状态校验：running / waiting+run（既有 422）
   ├─► has_unclosed_job（决策 9：pending/claimed → 422，双提交闭合）
   ├─► clear_cancel_flag（决策 8：DEL agent:cancel:{id}，仅入队路径）
   ├─► operator::insert(run_job)（既有）
   └─► create_agui_sse_stream（既有，SSE 响应形态不变）
```

---

## 设计要点

1. **入队清除的时序是正确性关键**：DEL 必须放在**全部校验通过之后、insert 之前**——若 422 拒绝路径也执行 DEL，会误删「当前未收口 run 的合法停止标志」（该 run 正等入口消费），直接破坏 stop 语义。决策 8 的「写入 job 前先行清除」即指接受路径，实现顺序严格为：校验 → DEL → insert。
2. **入队清除失败 → 拒绝入队（500）而非放行**：决策 5 的核心论断「入口 DEL 只可能消费『本次入队之后写入』的合法停止标志」以入队清除成功为前提；若 DEL 失败仍入队，残留标志会在入口被消费 → 误杀新 run，论断崩塌。故 fail-closed：POST /chat 返回 500 可重试。代价是 POST /chat 新增对 Redis 可用性的依赖——但 Redis 已是事件流核心依赖（ADR-014），且失败语义明确（5xx 可重试），符合 ADR-025 负面后果表「Redis 故障时…用户可重试」的分级。与此对照：**run 入口消费失败则 fail-open**（步骤 4/5），两类失败语义刻意不对称——写入侧失败必须显式暴露，运行侧失败不得误杀。
3. **`has_unclosed_job` 放 gateway 而非 `shared/db`**：查询需引用 `run_job` entity，而 `shared/db` 不得依赖 `shared/models`（ARCHITECTURE §3.2.4，db 层仅泛型 CRUD）；gateway handler 已有直连 entity 查询的先例（`conversation::Entity::find_by_id`）。放在 `chat.rs` 内与 `/chat/stop` 同文件共享，满足「同一查询点」（决策 9）。
4. **422 复用 `ApiError::Validation`**：error.rs 中 Validation 已映射 `UNPROCESSABLE_ENTITY`（422），且现行 `running`/`waiting` 拦截即用它——未收口 job 拦截复用同一变体（新消息文案区分），零 error.rs 改动。running 拦截与未收口 job 拦截并存：running 必伴随 claimed job（功能上被 4c 覆盖），但保留 4a 以给出更具体的「正在运行中」提示；4c 独立覆盖 pending/claimed 窗口（status 尚未 running 处）。
5. **软删过滤**：`has_unclosed_job` 必须过滤 `deleted_at IS NULL`——旧 job 软删后不构成未收口，否则历史删除记录会永久阻塞新入队（对停职/清理场景）。
6. **复用优先**：`clear_cancel_flag` 直接复用步骤 1 原语；AppState 增 `redis_pool` 复用 `connector::create_pool` 全局池——`create_pool` 是**进程级**全局缓存（gateway / worker 为独立进程，各自进程内 handler / sink 共享同一 URL 的池，零新增连接管理）。
7. **resume job 同样执行入队清除**：决策 8 明确「run 与 resume 两类 job 统一处理」——`chat_run` 中 DEL 在 job_type 分支之后、insert 之前，天然覆盖两类。
8. **检查-插入非原子（TOCTOU，已知限制，如实记录）**：`has_unclosed_job` 的 SELECT 与 `operator::insert` 之间无锁、无 DB 约束——极端并发双 POST（同会话）可双双通过 422 检查、各插入一个 job，产生同会话两个未收口 job，动摇决策 5「stop 标志消费对象唯一」的论断。该竞态与既有 `running` 状态检查（先读后写）同款，属应用层先读后写固有形态；本期按既有语义接受（前端发送受控、worker 串行消费 pending），**不作为阻断**。如需根治需部分唯一索引迁移（`agent_run_jobs(conversation_id) WHERE status IN ('pending','claimed') AND deleted_at IS NULL`），属「无新迁移」范围之外的后续决策，本计划不引入。
