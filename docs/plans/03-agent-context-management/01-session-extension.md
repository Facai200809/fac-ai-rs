# 步骤 1：Session 扩展——历史加载 + 滑动窗口

> 文件：`src/shared/schema/chat.rs`（改）、`src/agent/session.rs`（改）
> 依赖：无

---

## 目标

Session 新增 `load_from_db`（从 DB 按 turn 加载历史消息）和 `enforce_window`（按 distinct turn 裁剪内存历史），让跨调用恢复和单 run 内上下文控制成为可能。

---

## 模块结构

```
src/shared/schema/chat.rs        ← [改] Message +turn 字段
src/agent/session.rs             ← [改] +load_from_db, +enforce_window, +set_system_prompt, +last_user_message
```

---

## 核心定义

### 2.1 Message 增加 turn 字段

```rust
// src/shared/schema/chat.rs

/// 对话消息——master loop 上下文的基本单元
#[derive(Debug, Clone)]
pub struct Message {
    pub role: MessageRole,
    pub content: Vec<ContentBlock>,
    /// 所属轮次（从 1 递增的 loop 序号），用于滑动窗口按 turn 裁剪。
    /// None 表示未关联轮次（如 system 消息）。
    pub turn: Option<i32>,
}

impl Message {
    /// 用户纯文本消息
    pub fn user(text: impl Into<String>) -> Self { /* 已有实现，turn=None */ }
    /// 助理消息
    pub fn assistant(blocks: Vec<ContentBlock>) -> Self { /* turn=None */ }
    /// 系统消息
    pub fn system(text: impl Into<String>) -> Self { /* 已有实现 */ }
    /// 工具结果消息
    pub fn tool_result(result: &ToolResult) -> Self { /* 已有实现 */ }

    // ── 新增 ──
    /// 设置所属轮次（builder 风格）
    pub fn with_turn(mut self, turn: i32) -> Self {
        self.turn = Some(turn);
        self
    }
}
```

### 2.2 SessionConfig 新增字段

```rust
// src/agent/session.rs

pub struct SessionConfig {
    pub system_prompt: String,
    pub workspace_root: PathBuf,
    pub max_turns: usize,
    pub max_cost_usd: f64,
    pub tool_timeout_secs: u64,
    /// ── 新增 ──
    /// 滑动窗口大小（热区保留的最大 turn 数），默认 20
    pub max_context_window: usize,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            system_prompt: "你是一个通用任务助手。".into(),
            workspace_root: PathBuf::from("./workspace"),
            max_turns: 50,
            max_cost_usd: 5.0,
            tool_timeout_secs: 30,
            max_context_window: 20,  // ← 新增，默认 20
        }
    }
}
```

### 2.3 Session 新增方法

```rust
// src/agent/session.rs

impl Session {
    // ... 已有 new / new_in_memory / ensure_workspace / append / consume_turn / is_budget_exhausted / tool_context

    /// 从 DB 加载最近 N 个 turn 的历史消息并创建 Session
    ///
    /// 查询策略（两阶段）：
    /// 1. SELECT DISTINCT turn FROM chat_messages
    ///    WHERE conversation_id = $1 AND deleted_at IS NULL
    ///    ORDER BY turn DESC LIMIT $2
    /// 2. SELECT * FROM chat_messages
    ///    WHERE conversation_id = $1 AND turn IN (...) AND deleted_at IS NULL
    ///    ORDER BY turn ASC, created_at ASC
    ///
    /// 首条 system 消息会被丢弃（后续 ContextBuilder 会注入新 system_prompt）。
    pub async fn load_from_db(
        config: SessionConfig,
        conversation_id: i64,
        tenant_id: i64,
        user_id: i64,
        db: &DatabaseConnection,
    ) -> anyhow::Result<Self> {
        // 1. 查询最近 max_context_window 个 distinct turn 值
        // 2. 查询这些 turn 的全部消息
        // 3. 解析每行 → Message（role/content/turn 从 DB 列映射）
        // 4. 跳过首条 system 消息
        // 5. let history = ConversationHistory::from_messages(msgs)
        // 6. Session { id, conversation_id, tenant_id, user_id, config, history, budget, workspace }
        ...
    }

    /// 滑动窗口兜底：按 distinct turn 计数裁剪
    ///
    /// 保留 system（首条）+ 最近 N 个 turn 的全部消息。
    /// 仅在单次 run() 内 tool 执行后调用，不影响 DB。
    pub fn enforce_window(&mut self, max_turns: usize) {
        // 1. 从尾到头遍历，用 HashSet 收集 distinct turn 值
        // 2. 超出 max_turns 时记录截断点 keep_from_idx
        // 3. 保留 system + keep_from_idx 之后的消息
        ...
    }

    /// 替换首条 system 消息（ContextBuilder 调用）
    pub fn set_system_prompt(&mut self, prompt: &str) {
        // 若首条是 System → 原地替换
        // 否则 → insert(0, Message::system(prompt))
        ...
    }

    /// 获取最近一条 user 消息（任务锚点来源）
    pub fn last_user_message(&self) -> &str {
        // 从尾到头找 role=User 的消息，返回其 text content
        ...
    }
}
```

---

## 调用关系

```
调用方（agent/mod.rs 或 LoopEngine）
│
├─ Session::load_from_db(db, conv_id)
│     ├─ reader: SELECT DISTINCT turn ... LIMIT max_context_window
│     ├─ reader: SELECT * WHERE turn IN (...)
│     ├─ 逐行 parse → Vec<Message>（含 turn 字段）
│     └─ → Session { history, ... }
│
└─ loop 中每轮 tool 执行后:
      session.enforce_window(max_turns)
        ├─ 从后向前扫描 messages
        ├─ HashSet 计数 distinct turn
        └─ 截断超出部分（仅 in-memory）
```

---

## 设计要点

1. **turn 字段为何放 Message 而非外部追踪**：`enforce_window` 需要根据消息的 turn 属性做分组裁剪。如果 turn 存在外部 HashMap<usize, i32>（index → turn），每次消息增删都要同步维护，容易不一致。`Message.turn` 是自描述的——消息自己知道属于哪一轮。

2. **load_from_db 为何分两步而非单次查询**：单次查询 `SELECT * ... ORDER BY turn DESC LIMIT N` 只能取 N 条 message，不能保证覆盖 N 个完整的 turn。一个 turn 可能包含 user + assistant + 多个 tool_result，两步查询保证了窗口语义的严格性。

3. **load_from_db 为何用 `reader` 泛型查询而非 sea-orm Model API**：`db/reader.rs` 是项目约定的查询层，调用方通过泛型 `EntityTrait` 组合。查询语句用 `sea_orm::Query::find().filter().order_by().limit().all()` 即可，不需要自己写 SQL。

4. **enforce_window 的 `keep_from_idx` 上报截断点而非用 offset**：从后向前扫描 natural order，记录第一个需要丢弃的消息之后的位置。比 `drain(..take_count)` 更精确，因为 turn 内的消息条数不固定。

5. **Session 仍不持有 DB 连接**：`load_from_db` 接收 `&DatabaseConnection` 参数，用完后释放。Session 本身不持有 persist 引用，保持纯内存语义。
