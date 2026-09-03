# 步骤 2：覆盖登记去重（LoopEngine）

> 文件：`src/agent/loop_engine.rs` + `src/agent/store.rs`（读产物路径）
> 依赖：[步骤 1](./01-artifact-event-const.md)

---

## 目标

LoopEngine 维护会话级"已登记产物路径"集合 `artifact_seen`，`register_written_artifact` 据此区分**首次登记**与**覆盖登记**：覆盖登记时不新增 artifact 消息、发 `artifact-updated` 事件；首次登记维持 ADR-028 三动作。

## 模块结构

```
src/agent/
├── loop_engine.rs   ← 新增字段 artifact_seen + 覆盖判定
└── store.rs         ← 新增 load_artifact_paths()（供初始化）
```

## 核心定义

```rust
pub struct LoopEngine {
    // ...（既有字段）
    /// 本 run 已登记产物相对路径集合——用于区分"首次登记 / 覆盖登记"。
    /// 持久化模式在 run 启动时从会话当前 artifacts 初始化；内存模式为空。
    artifact_seen: std::collections::HashSet<String>,
}

impl ConversationContext { // store.rs
    /// 读取会话当前已登记产物相对路径集合（conversations.artifacts 的 path 投影）。
    /// 用于 LoopEngine 覆盖判定初始化；仅持久化模式调用。
    pub async fn load_artifact_paths(&self) -> anyhow::Result<HashSet<String>> { ... }
}

// register_written_artifact 改造（伪代码，覆盖判定）
async fn register_written_artifact(
    &self,
    session: &mut Session,
    rel_path: &str,
    batch: usize,
    turn: usize,
    delta_messages: &mut Vec<(Message, Option<i32>, Option<i32>)>,
    delta_artifacts: &mut Vec<ConversationArtifact>,
) {
    let suffix = file_suffix(rel_path);
    let size = /* 磁盘 stat → format_file_size，失败回退 "0B"（既有逻辑） */;

    // ADR-034：覆盖判定——insert 返回 true 表示首次
    let is_new = self.artifact_seen.insert(rel_path.to_string());
    let event_type = if is_new {
        // ① 首次：发 artifact-file-written；② 新增 artifact 消息（与轮次同坐标）；③ 收集索引
        self.emit_event(Custom { source, event_type: ARTIFACT_EVENT_TYPE, payload: { path, suffix, size } }).await;
        let msg = Message::assistant_artifact(rel_path, &suffix, &size).with_coord(batch as i32, turn as i32);
        delta_messages.push((msg.clone(), Some(batch as i32), Some(turn as i32)));
        session.append(msg);
    } else {
        // 覆盖：仅发 artifact-updated；不新增消息（消息层无重名）；③ 仍收集索引（落库 upsert）
        self.emit_event(Custom { source, event_type: ARTIFACT_EVENT_UPDATED_TYPE, payload: { path, suffix, size } }).await;
    };

    // ③ 无论首/覆盖，均收集（store 落库时按 path 去重/覆盖，见步骤 3）
    delta_artifacts.push(ConversationArtifact { path: rel_path.to_string(), suffix, size });
}
```

## 调用关系

```
LoopEngine::run 启动（session 就绪后）
   └─► init_artifact_seen()  ──store.load_artifact_paths()（持久化）──► HashSet<path>
   └─► 内存模式：空集合

FEEDBACK 轮（工具结果完整成功 → produces_artifact && !is_error && !suspended）
   └─► register_written_artifact
         ├─ is_new → artifact-file-written + artifact 消息 + delta_artifacts
         └─ 覆盖  → artifact-updated（不新增消息）+ delta_artifacts
```

## 设计要点

1. **集合初始化来源是 `conversations.artifacts`**：它是会话级产物索引，直接表达"已登记路径"；跨 batch/跨 run（如 tetris 在 batch2 覆盖）也能正确识别覆盖。内存模式无 DB，集合为空 → 首次登记语义，行为与现状一致。
2. **`HashSet::insert` 的返回值即覆盖判定**：一次写回，避免 `contains + insert` 两次查。
3. **覆盖不新增消息，保留首条**：消息表保留历史留痕，但不再为同一 path 累积重名（用户核心诉求）；产物最新 `size` 由步骤 3 索引 upsert 表达。
4. **replay / 挂起分支复用**：既有 `consume_and_replay` 与挂起边界在覆盖判定改造后同样走 `register_written_artifact`，语义统一；需在单测中覆盖（步骤 5）。
5. **线程安全与生命周期**：`artifact_seen` 是 `LoopEngine` 实例字段，单 agent 闭环内串行；`register_written_artifact(&self, ...)` 需要非 `&mut self` 访问插入 → 因 `emit_event` 已取 `&self`，将 `artifact_seen` 改为 `Mutex<HashSet>` 或 `&mut self` 权衡：倾向 `Mutex<HashSet<String>>`（与 `mcp_assembled` 类似用锁），避免大量 `&mut self` 传播。