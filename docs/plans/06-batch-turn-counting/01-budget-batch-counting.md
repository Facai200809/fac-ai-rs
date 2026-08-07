# 步骤 1：内存计数改造（Budget.batch / total_turns / start_batch）

> 文件：`src/agent/session.rs`、`src/agent/tool/`、`src/agent/hook/`
> 依赖：无

---

## 目标

在内存层引入 batch 计数：`Budget` 增加 `batch`（批次号）与 `total_turns`（会话级累计轮次），`turns` 语义改为 batch 内相对轮次；提供 `start_batch()` 完成 batch+1、turn 归零；`ToolContext` / `HookContext` 携带 batch，供工具执行与 hook 日志对齐坐标。

---

## 模块结构

```
src/agent/
├── session.rs        ← [改] Budget / Session 扩展
├── tool/             ← [改] ToolContext + batch（结构体定义所在文件）
└── hook/             ← [改] HookContext + batch（结构体定义所在文件）
```

---

## 核心定义

```rust
/// 预算追踪——批次轮次 + 成本
#[derive(Debug, Clone, Default)]
pub struct Budget {
    /// 当前批次号（从 1 起；0 = 尚无用户输入）
    pub batch: usize,
    /// 当前 batch 内已执行轮次（0 起，每次 start_batch 归零）
    pub turns: usize,
    /// 会话级累计轮次（跨 batch 单调递增，checkpoint 投影 total_turns）
    pub total_turns: usize,
    /// 已消耗成本（美元，由 Provider 层回传）
    pub cost_usd: f64,
    /// 轮次上限（0 = 无限制）
    pub max_turns: usize,
    /// 成本上限（0 = 无限制）
    pub max_cost_usd: f64,
}

impl Budget {
    /// 创建预算追踪器（batch = 0, turns = 0, total_turns = 0）
    pub fn new(max_turns: usize, max_cost_usd: f64) -> Self { ... }

    /// 检查是否仍在预算内（逻辑不变：turns 按 batch 内相对值参与熔断）
    pub fn is_within(&self) -> bool { ... }

    /// 累加一轮 + 成本（turns +1、total_turns +1、cost +cost）
    pub fn consume(&mut self, cost: f64) { ... }

    /// 开启新批次：batch +1，turns 归 0（total_turns 不动）
    pub fn start_batch(&mut self) { ... }
}
```

```rust
impl Session {
    /// 开启新批次（用户输入 / ask_user 回复触发，ADR-006）
    pub fn start_batch(&mut self) { ... }   // 委托 budget.start_batch()

    /// 构造工具执行上下文（携带 batch 坐标）
    pub fn tool_context(&self) -> ToolContext {
        ToolContext {
            /* 既有字段不变 */
            batch: self.budget.batch,   // [新]
            turn: self.budget.turns,
        }
    }

    /// 从 checkpoint 恢复执行现场（batch / turns / total_turns / cost 一并恢复）
    pub fn restore_from_snapshot(&mut self, restore: CheckpointRestore) { ... }
}
```

```rust
/// 工具执行上下文（agent/tool/ 下既有结构体，新增 batch 字段）
pub struct ToolContext {
    pub session_id: String,
    pub conversation_id: Option<i64>,
    pub tenant_id: i64,
    pub user_id: i64,
    pub workspace: PathBuf,
    /// 批次号（ADR-006，工具审计与 hook 日志对齐用）
    pub batch: usize,
    pub turn: usize,
}

/// Hook 上下文（agent/hook/ 下既有结构体，新增 batch 字段）
pub struct HookContext {
    pub session_id: String,
    pub conversation_id: Option<i64>,
    /// 批次号（ADR-006）
    pub batch: usize,
    pub turn: usize,
}
```

---

## 调用关系

```
LoopEngine.run()/resume() ──▶ Session::start_batch() ──▶ Budget::start_batch()
                                                              │ batch+1, turns=0
Session::tool_context() ──▶ ToolContext { batch, turn } ──▶ Tool::call / HookContext
Session::restore_from_snapshot() ──▶ Budget { batch, turns, total_turns, cost } 恢复
```

---

## 设计要点

1. **batch 放 Budget 而非 Session**：turns 恢复逻辑已集中在 `Budget`（`restore_from_snapshot` 直接赋值），batch 与 turn 同为「执行现场」，同处恢复最不易漏；`is_within()` 熔断逻辑零改动（turns 现在天然是 batch 内相对值，语义自洽）。
2. **total_turns 必须新增**：`chat_conversations.total_turns` 与 REPL 展示语义为会话级累计；turn 归零后累计值无法从 (batch, turn) 推导（各 batch 轮次数不固定），必须显式维护，否则持久化层累计语义断裂。
3. **batch 从 1 起、turn 保持 0-based**：首条用户输入 = batch 1；`Budget::new` 时 batch=0 表示「尚无输入」，避免与"batch 1 的 turn 0"混淆；turn 沿用现有"第一轮 = 0"语义，存量消息 turn 含义不变（仅是量纲改为 batch 内）。
4. **start_batch 是纯内存操作**：不触碰 DB；batch 递增与持久化（checkpoint 投影）解耦，由步骤 4/5 负责落盘，保证内存态与落盘态以 checkpoint 为唯一同步点。
5. **ToolContext / HookContext 只加字段，测试构造点须同步**：新增字段在步骤 4 由 LoopEngine 填充；但 `src/test/unit/hook_engine.rs`（`mock_ctx` / `ctx_a` / `ctx_b` 三处）、`src/test/unit/builtin_tools.rs`（`make_ctx`）、`src/test/unit/script_runtime.rs`（`make_ctx`）直接构造这两个结构体，本步骤须同步补 `batch: 0` 占位，保证每步交付可编译（语义用例在步骤 7 补全）。
