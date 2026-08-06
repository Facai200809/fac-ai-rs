# 步骤 5：挂起恢复流程（resume_loop）

> 文件：`src/migration/m20260806_000002_resume_decisions.rs` + `src/shared/models/agent.rs` + `src/agent/store.rs` + `src/agent/mod.rs` + `src/agent/loop_engine.rs` + `src/cli/agent.rs`
> 依赖：[步骤 4](./04-suspend-state-model.md)、[步骤 2](./02-store-checkpoint.md)
> 对应契约：`agent-contract.md` §5（状态驱动恢复）、§10（resume 子命令）、`database-contract.md` §5（决策表）

---

## 目标

- 新建 `agent_resume_decisions` 表（迁移 m000002）与 Entity。
- `ConversationContext` 增加决策读写：`save_resume_decisions` / `load_pending_decisions` / `consume_decisions`。
- 新增 `agent::resume_loop` 入口 + CLI `mas agent resume`。
- LoopEngine 恢复时：`Waiting` + 有决策 → 消费决策 → replay 挂起调用 → 继续 step loop。

## 模块结构

```
src/
├── migration/m20260806_000002_resume_decisions.rs  ← [新] 建表 + 索引（conversation_id / conversation_id+tool_use_id）
├── migration/mod.rs                                 ← [改] 登记
├── shared/models/agent.rs                           ← [改] +resume_decision Entity
├── agent/store.rs                                   ← [改] 决策读写方法
├── agent/mod.rs                                     ← [改] +resume_loop()
├── agent/loop_engine.rs                             ← [改] 恢复流程消费决策 + replay
└── cli/agent.rs                                     ← [改] +resume 子命令
```

## 核心定义

```rust
// ── models/agent.rs ──
pub mod resume_decision {
    entity_base_with_tenant!("agent_resume_decisions", {
        conversation_id: i64,
        tool_use_id: String,          // 对应挂起的调用
        action: String,               // resume | cancel
        mode: String,                 // replay | use_result | pass_to_tool
        value: Option<Json>,          // use_result 时的决策结果 / pass_to_tool 时的参数
    });
}

// ── store.rs ──
impl ConversationContext {
    /// 写入恢复决策（按 tool_use_id 幂等：已存在则更新而非重复插入）
    pub async fn save_resume_decisions(&self, decisions: &[ResumeDecision]) -> anyhow::Result<()>;
    /// 读取该 conversation 全部未消费决策
    pub async fn load_pending_decisions(&self) -> anyhow::Result<Vec<ResumeDecision>>;
    /// 消费决策（软删 + 清空 run_snapshots.state 中的 suspended_calls）
    pub async fn consume_decisions(&self) -> anyhow::Result<()>;
}

// ── mod.rs / cli ──
pub struct ResumeDecision {
    pub tool_use_id: String,
    pub action: ResumeAction,        // Resume / Cancel
    pub mode: ResumeMode,            // Replay / UseResult / PassToTool
    pub value: Option<serde_json::Value>,
}

pub async fn resume_loop(cfg: &AppConfig, conversation_id: i64, decisions: Vec<ResumeDecision>) -> anyhow::Result<LoopOutcome>;
```

## 调用关系

```
mas agent resume ──▶ resume_loop ──▶ save_resume_decisions ──▶ run（持久化模式）
      │
      ▼
run() 开头 load_checkpoint ──▶ restore_from_snapshot
      │
      ├─ run_status == Waiting？
      │     ├─ 否 → 报错"无挂起可恢复"（agent-contract.md §10）
      │     └─ 是 → load_pending_decisions
      │             ├─ Resume + Replay     → 以原参数重新执行工具
      │             ├─ Resume + UseResult  → 决策 value 作为 ToolResult 注入
      │             ├─ Resume + PassToTool → 未实现 → 明确报错（不静默降级）
      │             └─ Cancel              → 注入 ToolResult::error("已取消")
      │             挂起结果注入 history；consume_decisions；run_status = Running
      ▼
进入 step loop（run_inner 继续）
```

## 设计要点

1. **状态驱动恢复**（对齐 `agent-contract.md` §5）：无独立 ResumeInput 参数——恢复 = 持久化决策 + run 状态推导。`resume_loop` 只是"写决策 + 再跑一次 run"的便捷入口。
2. **部分恢复**：只有已提交决策的调用被 replay，其余仍挂起（等待更多决策）；每次 run 只消费当前决策，未解决的调用保持 `Waiting`。
3. **决策幂等**：同一 `tool_use_id` 的决策 upsert（最后一次为准），防止重复提交（`database-contract.md` 索引 `(conversation_id, tool_use_id)`）。
4. **pass_to_tool 预留**：本期枚举定义但不实现，命中即报"未支持"（`agent-contract.md` §10 resume 运行保证）。
