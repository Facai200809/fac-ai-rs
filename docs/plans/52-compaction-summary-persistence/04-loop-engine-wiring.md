# 步骤 04：loop_engine 接线（摘要在压缩当轮随 checkpoint 落库）

> 文件：`src/agent/loop_engine.rs`
> 依赖：[02](./02-store-persist-and-read.md)、[03](./03-compactor-continuity.md)

---

## 目标

让"本轮刚发生压缩"产生的摘要，随当轮 StepEnd checkpoint **同事务**落库；同时保证非压缩轮不重复落旧摘要。

## 模块结构

```
src/agent/
└── loop_engine.rs   ← maybe_compact 返回 bool;persist_step 增 summary 参;全量调用点同步
```

## 核心定义

签名变更：

```rust
/// 返回本轮是否发生了压缩（true = 生成了新摘要，需随当轮 checkpoint 落库）
async fn maybe_compact(&self, session: &mut Session) -> anyhow::Result<bool> {
    // ...既有 needs_compaction / compact_history 逻辑...
    // true 分支：压缩成功 → return Ok(true)
    // 其它(不需要/失败) → return Ok(false)
}

async fn persist_step(
    &self,
    session: &Session,
    messages: Vec<(Message, Option<i32>, Option<i32>)>,
    execs: Vec<ToolExecRecord>,
    artifacts: Vec<ConversationArtifact>,
    status: &'static str,
    state: Option<serde_json::Value>,
    summary: Option<CompactionSummaryDraft>,   // 新增：本轮刚生成的摘要
) -> anyhow::Result<()> {
    // 组装 CheckpointDelta 时带上 summary 字段
}
```

`compact_history` 调用处透传上次摘要：

```rust
compact_history(&session.history, provider, base_prompt, session.compaction_summary.as_deref()).await
```

StepEnd 主路径（当前 `loop_engine.rs` 约 1461–1464 处）接线：

```rust
// ── 上下文压缩检查（每 turn 结束后）──
let did_compact = self.maybe_compact(session).await?;

// ── StepEnd checkpoint（唯一写入口）──
let summary_draft = if did_compact {
    session.compaction_summary.clone().map(|s| CompactionSummaryDraft { summary: s })
} else {
    None
};
self.persist_step(session, delta_messages, delta_execs, Vec::new(), "running", None, summary_draft).await?;
```

**全量同步**：`persist_step` 的所有调用点都必须补 `summary` 参数——非压缩轮统一传 `None`。调用点包括（按 `loop_engine.rs` 现有 grep 定位）：StepEnd 主路径、finish 轮（约 1444 行）、stopped 收口 checkpoint、run 末尾最终 checkpoint、resume/waiting checkpoint 等，逐一改为 `None` 或对应压缩轮传 `Some`。

## 调用关系

```
run_inner(每轮结束)
  └→ maybe_compact → 返回 did_compact
  └→ persist_step(..., summary_draft) → store.checkpoint(&delta) ─同事务─> chat_compaction_summaries
```

## 设计要点

1. `maybe_compact` 返回 bool 而非让 `persist_step` 直接读 `session.compaction_summary`：后者既含"本轮刚生成的"也含"恢复来的旧摘要"，无法区分是否已落库；bool 标记保证只落新压缩、不重复落旧摘要。
2. 坐标用当轮 `session.budget`（persist_step 已填 delta.batch/turn）：压缩点坐标=触发压缩那一轮，与消息落盘同轮，与 ADR-052 分界语义一致。
3. 压缩失败（Err 分支）返回 false：回退未压缩历史，不落摘要，保持既有行为。
4. `persist_step` 全调用点同步：避免漏掉时序路径导致参数缺失编译失败，也保证非压缩轮不漏填 `None`。

### persist_step 调用点全清单（按 loop_engine.rs 行号，逐个确认传 None/Some）

| 行号 | 所在路径 | 传参 |
|------|---------|------|
| 394 | stopped 收口安全点 | `None` |
| 1055 | 挂起 recovering 落库 | `None` |
| 1085 | 首轮即停 stopped | `None` |
| 1153 | 异常失败落库（保审计） | `None` |
| 1217 | 切 stopped | `None` |
| 1256 / 1272 / 1290 | 挂起 checkpoint | `None` |
| 1342 | waiting 批次边界 | `None` |
| 1444 | finish 轮 StepEnd | `None`（finish 在压缩检查 1459 之前 return，不触发压缩） |
| **1464** | **StepEnd 主路径** | `Some`（`did_compact=true` 时），否则 `None` |

仅在 **1464** 按 `did_compact` 拼 `summary_draft`；其余全部硬编码 `None`（这些路径不经历 `maybe_compact`）。