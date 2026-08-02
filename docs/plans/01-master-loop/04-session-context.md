# 步骤 4：Session 管理与上下文管理

> 文件：`src/agent/session.rs`
> 依赖：[步骤 1](./01-core-types.md)（Message、ConversationHistory 来自 shared/schema/chat）

---

## 目标

管理一次完整的 agent 会话：持有对话历史、追踪预算消耗（轮次 + 成本）、提供工具执行上下文。Session 是 LoopEngine 的运行时状态容器。

---

## 模块结构

```
src/agent/
└── session.rs    ← Session + Budget + SessionConfig
```

---

## 4.1 SessionConfig（会话配置）

```rust
use std::path::PathBuf;

/// 会话启动配置
#[derive(Debug, Clone)]
pub struct SessionConfig {
    /// System prompt（注入 LLM 首条 system 消息）
    pub system_prompt: String,

    /// 沙箱 workspace 路径（工具文件读写边界）
    pub workspace: PathBuf,

    /// 最大轮次（0 = 无限制）
    pub max_turns: usize,

    /// 成本上限（美元，0 = 无限制）
    pub max_cost_usd: f64,

    /// 单次工具执行超时（秒）
    pub tool_timeout_secs: u64,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            system_prompt: "你是一个通用任务助手。".into(),
            workspace: PathBuf::from("./workspace"),
            max_turns: 50,
            max_cost_usd: 5.0,
            tool_timeout_secs: 30,
        }
    }
}
```

---

## 4.2 Budget（预算追踪）

```rust
/// 预算追踪——轮次 + 成本
#[derive(Debug, Clone, Default)]
pub struct Budget {
    /// 已执行轮次
    pub turns: usize,
    /// 已消耗成本（美元，由 Provider 层回传）
    pub cost_usd: f64,
    /// 轮次上限（0 = 无限制）
    pub max_turns: usize,
    /// 成本上限（0 = 无限制）
    pub max_cost_usd: f64,
}

impl Budget {
    pub fn new(max_turns: usize, max_cost_usd: f64) -> Self { ... }

    /// 检查是否仍在预算内
    pub fn is_within(&self) -> bool {
        let turn_ok = self.max_turns == 0 || self.turns < self.max_turns;
        let cost_ok = self.max_cost_usd <= 0.0 || self.cost_usd < self.max_cost_usd;
        turn_ok && cost_ok
    }

    /// 累加一轮 + 成本
    pub fn consume(&mut self, cost: f64) {
        self.turns += 1;
        self.cost_usd += cost;
    }
}
```

---

## 4.3 Session（会话状态）

```rust
use crate::shared::schema::chat::{Message, ConversationHistory};
use crate::agent::tool::ToolContext;
use uuid::Uuid;

/// 一次 agent 会话的完整状态
pub struct Session {
    /// 唯一标识
    pub id: String,
    /// 会话配置
    pub config: SessionConfig,
    /// 对话历史
    pub history: ConversationHistory,
    /// 预算追踪
    pub budget: Budget,
}

impl Session {
    /// 创建新会话
    pub fn new(config: SessionConfig) -> Self {
        let id = Uuid::new_v4().to_string();
        let history = ConversationHistory::new(&config.system_prompt);
        let budget = Budget::new(config.max_turns, config.max_cost_usd);
        Self { id, config, history, budget }
    }

    /// 追加消息到历史
    pub fn append(&mut self, msg: Message) {
        self.history.append(msg);
    }

    /// 消费一轮预算
    pub fn consume_turn(&mut self, cost: f64) {
        self.budget.consume(cost);
    }

    /// 预算是否耗尽
    pub fn is_budget_exhausted(&self) -> bool {
        !self.budget.is_within()
    }

    /// 构造工具执行上下文（传给 Tool::call）
    pub fn tool_context(&self) -> ToolContext {
        ToolContext {
            session_id: self.id.clone(),
            workspace: self.config.workspace.clone(),
            turn: self.budget.turns,
        }
    }
}
```

---

## 4.4 调用关系

```
创建阶段（agent run 命令入口）：
  Session::new(SessionConfig {
      system_prompt: "...",
      workspace: "/sandbox/ws-xxx",
      max_turns: 50,
      max_cost_usd: 5.0,
      ...
  })

LoopEngine 内（步骤 6）：
  ┌──────────────────────────────────────────────┐
  │  LoopEngine 持有 &mut Session                 │
  │                                                │
  │  每轮迭代：                                    │
  │  1. session.history → 构造 Provider 请求       │
  │  2. LLM 返回 → session.append(assistant_msg)  │
  │  3. 工具执行 → session.tool_context() 提供 ctx│
  │  4. session.append(tool_result_msg)           │
  │  5. session.consume_turn(cost)                │
  │  6. session.is_budget_exhausted() → 决定终止  │
  └──────────────────────────────────────────────┘
```

---

## 4.5 设计要点

1. **Session 不做持久化**（当前阶段）：内存中持有即可。未来支持 state resume 时，加 `SessionStore` trait（in-memory / file / DB）。

2. **Budget 是 Session 的内部状态**：LoopEngine 通过 `session.is_budget_exhausted()` 查询，不直接操作 Budget，保持职责清晰。

3. **ToolContext 每轮重新构造**：因为 `turn` 号会变。ToolContext 是轻量克隆（session_id 和 workspace 都是 clone），不构成性能瓶颈。

4. **workspace 来自沙箱分配**：每个 session 对应一个沙箱内的隔离目录，由上层（未来沙箱管理模块）分配。当前阶段先用配置路径。

5. **成本回传由 Provider 层负责**：Provider 执行 LLM 调用后返回 token 用量，LoopEngine 调用 `session.consume_turn(cost)`。成本计算逻辑在 Provider 层（步骤 5），Session 只做累加。

---

## 4.6 伪代码：Session 在 LoopEngine 中的使用

```rust
let mut session = Session::new(config);

loop {
    // 1. 推理
    let response = provider.chat(&session.history, &registry.tool_specs()).await?;

    // 2. 记录 assistant 消息
    session.append(response.to_message());

    // 3. 消费预算
    session.consume_turn(response.cost_usd);

    // 4. 检查终止
    if response.stop_reason == EndTurn || session.is_budget_exhausted() {
        break;
    }

    // 5. 工具执行
    let ctx = session.tool_context();
    for call in response.tool_calls {
        let result = registry.get(&call.name).call(call.args, &ctx).await;
        session.append(Message::tool_result(&result));
    }
}
```
