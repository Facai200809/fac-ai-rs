# Agent 上下文管理设计方案

> v0.2 | 热区滑动窗口 + 冷/温记忆注入 system_prompt

---

## 1. 决策总览

| 层 | 存储 | 注入方式 | 策略 |
|:---|:---|:---|:---|
| **冷** | `mem_cold` | system_prompt | 长期用户画像，按 confidence 降序，无数量限制 |
| **温** | `mem_warm` | system_prompt | 近期会话摘要，过滤过期，最大 10 条（可配置） |
| **热** | `chat_messages` | messages 列表（`ConversationHistory`） | **滑动窗口**，总是取最近 N 轮，N=20（可配置），以 **turn**（一次 `user→assistant` 完整往返）为计数单位 |
| **工具输出** | 消息内嵌（≤50KB）/ 文件落盘（>50KB） | tool_result 占位符 | 单次工具调用输出最大 50KB（可配置），超出部分落盘 + 提示 LLM 按需读取 |

### 关键决策

**决策 1：mem_hot 表废弃，用 chat_messages + LIMIT 替代。**

| 对比维度 | mem_hot 表方案 | chat_messages + LIMIT 方案 |
|:---|:---|:---|
| 存储 | 消息写入 chat_messages + 同时复制关键信息到 mem_hot | 消息仅写入 chat_messages |
| 加载 | 查询 mem_hot（`WHERE conversation_id`） | 查询 chat_messages（`ORDER BY created_at DESC LIMIT N`） |
| LLM 工具 `memory_write` | 写入 mem_hot（当前行为） | 写入 mem_hot 改为写入 mem_warm（跨会话可追溯）或直接废弃该工具 |
| LLM 工具 `memory_read` | 读取 mem_hot（当前行为） | 改为读取 mem_warm + mem_cold（LLM 通过工具获取跨会话记忆），当前会话信息由 messages 滑动窗口自然覆盖 |
| 数据一致性 | 需维护两张表同步 | 单一数据源 |
| 查询成本 | 额外索引 + 查询 | 与消息落盘复用同一索引 `(conversation_id, created_at)` |

`mem_hot` 存在的唯一价值是让 LLM 通过 `memory_read` 工具主动查询——但 messages 滑动窗口已经覆盖了当前会话上下文，不需要另一张表来缓存。

**决策 2：滑动窗口以 turn 为计数单位，不是 message 条数。**

一个 turn = 一次完整的 `user → LLM 推理 → tool_calls 执行 → tool_results` 往返。一个 turn 内可能产生几十条 tool_result message，但它们属于**同一轮**——这些 tool_result 是当前推理的必要上下文，不应被窗口裁剪打断。

计数方式：`chat_messages` 已有 `turn` 字段（int, 从 1 递增），`load_from_db` 查询时取最近 N 个 distinct turn 值范围内的全部消息；`enforce_window` 按 distinct turn 值计数而非 message 条数。

**决策 3：工具输出截断兜底。** 滑动窗口只管轮数，不管单条消息体积。若一次工具调用返回 500KB 日志，一条消息就撑爆窗口。必须像 OpenCode 那样加单条截断：最大 50KB，超出落盘 + 占位符提示。

**决策 4：一期范围仅落地热区滑动窗口 + 工具输出截断。** 记忆下沉策略（冷/温记忆自动更新、mem_hot 清理）后续补充。

---

## 2. 问题定义

### 现状

| 能力 | 状态 |
|:---|:---|
| 消息落盘（每轮 save_msg） | 已实现 |
| 历史加载（跨调用恢复上下文） | **缺失**——每次 `Session::new` 创建空 `ConversationHistory` |
| 超长上下文处理（消息过多后裁剪） | **缺失**——消息无限累积直至 token 超限 |
| 冷/温记忆注入 system prompt | **缺失**——记忆仅作为工具让 LLM 自行调用读取 |
| 动态 system prompt（工具清单自动生成） | **缺失**——使用静态字符串常量 `MASTER_SYSTEM_PROMPT` |

### 一期目标

1. **滑动窗口**：Session 创建时从 `chat_messages` 加载最近 N 轮（N=20，以 turn 计数），超出窗口的消息不在内存中保留（DB 中仍持久化，可追溯）
2. **单 run 内兜底**：若单次 `run()` 内轮数超出 N，超出窗口尾部的消息从内存中丢弃（DB 中仍保留）
3. **工具输出截断**：单次工具调用输出 > 50KB 时截断，完整输出落盘，消息内注入指向文件路径的占位符提示
4. **动态 system prompt**：冷/温记忆在 system prompt 组装时注入

---

## 3. 架构总览

```
LoopEngine.run()
│
├─ Session::load_from_db(conversation_id)    ← 从 chat_messages 取最近 N 个 turn
│   │                              ┌────────── SELECT DISTINCT turn
│   │                              │           ORDER BY turn DESC LIMIT 20
│   │                              │           再加载这些 turn 的全部消息
│   ↓                              │
│   history = [system, turn(K-N+1)...turn(K)]  ← 滑动窗口
│
├─ ContextBuilder.build()                    ← 组装 system_prompt
│   ├─ base_prompt（角色定义）
│   ├─ 工具清单（ToolRegistry 自动生成）
│   ├─ 冷记忆（mem_cold, entity=user_id）
│   ├─ 温记忆（mem_warm, entity=user_id, 过滤过期, 最多 10 条）
│   └─ 任务锚点（user_message，防上下文漂移）
│
├─ while loop:
│   ├─ LLM 推理
│   ├─ 工具执行
│   │   └─ truncate_output()  ← 单次工具输出 > 50KB？截断 + 落盘 + 占位符
│   ├─ 结果注入 history
│   └─ enforce_window(max_turns)
│       └─ distinct turns > N？
│           └─ 裁剪：保留 system + 最近 N 个 turn 的全部消息
│
└─ save_msg() 落盘（已有的行为）
```

---

## 4. 数据模型

**无数据库表结构变更。**

chat_messages 现有字段已足够：

```sql
-- 现有表结构（不变）
chat_messages (
    id BIGINT PRIMARY KEY,
    tenant_id BIGINT NOT NULL,
    conversation_id BIGINT NOT NULL,
    role VARCHAR NOT NULL,          -- "system" | "user" | "assistant" | "tool"
    content JSONB NOT NULL,         -- 消息内容（包括 tool_call_id 等）
    token_count INTEGER,            -- token 估算
    turn INTEGER,                   -- 所属轮次
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL,
    deleted_at BIGINT
);

-- 已有索引（不变）
CREATE INDEX idx_msg_conv_time ON chat_messages (conversation_id, created_at);
```

mem_warm 需一个索引优化（当前无 entity 索引）：

```sql
-- 温记忆查询优化
CREATE INDEX idx_mem_warm_entity ON mem_warm (entity_id, entity_type, expires_at)
    WHERE deleted_at IS NULL;
```

---

## 5. 核心模块设计

### 5.1 ContextBuilder（上下文组装器）

```
文件: src/agent/context/mod.rs + src/agent/context/builder.rs
职责: 动态组装 system_prompt，注入冷/温记忆 + 工具清单 + 任务锚点
```

```rust
pub struct ContextBuilder {
    base_prompt: String,         // 原始 system_prompt 模板
}

impl ContextBuilder {
    pub fn new(base_prompt: String) -> Self;

    /// 组装完整 system_prompt
    ///
    /// 组装顺序（按优先级）：
    /// 1. 安全策略（如有）
    /// 2. base_prompt（角色定义）
    /// 3. 工具清单（从 ToolRegistry 自动生成）
    /// 4. 冷记忆（长期用户画像）
    /// 5. 温记忆（近期会话摘要，过滤过期，最多 N 条）
    /// 6. 任务锚点（user_message）
    pub async fn build(
        &self,
        tools: &[ToolSpec],
        cold_memories: &[MemoryRecord],
        warm_memories: &[MemoryRecord],     // 最大 10 条，由调用方截断
        task_anchor: Option<&str>,
    ) -> String;
}
```

### 5.2 MemoryInjector（记忆加载与格式化）

```
文件: src/agent/context/memory_injector.rs
职责: 从 cold / warm 二表加载记忆，过滤、排序、截断、格式化
```

```rust
pub struct MemoryInjector {
    db: DatabaseConnection,
    /// 温记忆最大注入条数
    max_warm_records: usize,     // 默认 10
}

impl MemoryInjector {
    pub fn new(db: DatabaseConnection, max_warm_records: usize) -> Self;

    /// 加载冷记忆
    /// - entity_id + entity_type 匹配
    /// - 按 confidence 降序
    /// - 无数量限制（冷记忆通常数量少）
    pub async fn load_cold(
        &self,
        tenant_id: i64,
        entity_id: i64,
        entity_type: &str,
    ) -> Vec<MemoryRecord>;

    /// 加载温记忆
    /// - entity_id + entity_type 匹配
    /// - 过滤 expires_at 已过期的
    /// - 按 created_at 降序，取前 max_warm_records 条
    pub async fn load_warm(
        &self,
        tenant_id: i64,
        entity_id: i64,
        entity_type: &str,
    ) -> Vec<MemoryRecord>;

    /// 一步加载全部并格式化为 prompt 片段
    ///
    /// 返回 None 表示无记忆（空注入）
    pub async fn inject(
        &self,
        tenant_id: i64,
        user_id: i64,
    ) -> Option<MemoryInjection>;
}

pub struct MemoryInjection {
    pub cold_section: Option<String>,   // 格式化后的冷记忆段落
    pub warm_section: Option<String>,   // 格式化后的温记忆段落
}
```

**注入格式示例**：

```markdown
## 长期记忆（用户画像）

以下是你已知的关于当前用户的长期偏好和背景信息:

- preferred_language: 中文
- technical_level: 高级
- focus_areas: Rust、系统编程、分布式系统

## 近期记忆

以下是从近期会话中提取的关键信息:

- 上次会话讨论了 agent master loop 的实现方案
- 用户偏好简洁的代码风格，不喜欢过度抽象
```

### 5.3 Session 扩展（历史加载 + 滑动窗口）

```
修改: src/agent/session.rs
新增: Session::load_from_db(), Session::enforce_window()
```

**计数单位：turn。** 一个 turn = 一次 `user → LLM 推理 → tool_calls 执行 → tool_results` 往返。`chat_messages` 表已有 `turn` 列（int 递增），直接复用。

```rust
impl Session {
    /// 从 DB 加载最近 N 个 turn 的历史消息并创建 Session
    ///
    /// 查询策略（两阶段）：
    /// 1. SELECT DISTINCT turn FROM chat_messages
    ///    WHERE conversation_id = $1 AND deleted_at IS NULL
    ///    ORDER BY turn DESC LIMIT $2
    /// 2. SELECT * FROM chat_messages
    ///    WHERE conversation_id = $1 AND turn IN (...)
    ///    AND deleted_at IS NULL
    ///    ORDER BY turn ASC, created_at ASC
    ///
    /// 首条消息如果是 system → 丢弃（将被新的 system_prompt 替换）。
    pub async fn load_from_db(
        config: SessionConfig,
        conversation_id: i64,
        tenant_id: i64,
        user_id: i64,
        db: &DatabaseConnection,
    ) -> anyhow::Result<Self>;

    /// 滑动窗口兜底：按 turn 计数裁剪
    ///
    /// 保留 system + 最近 N 个 turn 的全部消息（N=max_window_turns）。
    /// 仅在单次 run() 内 tool 执行后调用，不影响 DB 持久化数据。
    pub fn enforce_window(&mut self, max_window_turns: usize);
}
```

**enforce_window 逻辑（按 turn 计数）**：

```rust
pub fn enforce_window(&mut self, max_turns: usize) {
    // 从尾到头收集 distinct turn 值
    let mut seen_turns = std::collections::HashSet::new();
    let mut keep_from_idx = 0;
    for (i, msg) in self.history.messages.iter().enumerate().rev() {
        if let Some(turn) = msg.turn {
            seen_turns.insert(turn);
            if seen_turns.len() > max_turns {
                keep_from_idx = i + 1;
                break;
            }
        }
    }

    // 保留 system（首条）+ keep_from_idx 之后的消息
    let system_msg = self.history.messages.first().cloned();
    let recent: Vec<_> = self.history.messages
        .drain(keep_from_idx..)
        .collect();

    self.history.messages.clear();
    if let Some(sys) = system_msg {
        if matches!(sys.role, MessageRole::System) {
            self.history.messages.push(sys);
        }
    }
    self.history.messages.extend(recent);
}
```

### 5.4 工具输出截断

```
文件: src/agent/context/truncator.rs（新增）
职责: 单次工具调用输出超过阈值时截断，完整内容落盘，消息内注入占位符
```

**参考**：OpenCode `truncation.ts`（2000 行 / 50KB 截断 + `[Old tool result content cleared]` 占位符）。

```rust
pub struct OutputTruncator {
    /// 最大输出字节数（默认 50KB = 51200）
    max_bytes: usize,
    /// 工作空间根目录（如 /data/workspace/{conversation_id}）
    workspace_dir: PathBuf,
    /// 截断文件在 workspace 下的子路径（如 .mas/cache/tool-outputs）
    cache_subdir: PathBuf,
}

impl OutputTruncator {
    pub fn new(max_bytes: usize, workspace_dir: PathBuf) -> Self;

    /// 截断工具输出
    ///
    /// - output.len() <= max_bytes → 原样返回
    /// - output.len() >  max_bytes → 保留前 max_bytes/2 + 后 max_bytes/2
    ///                              完整内容写入 {workspace}/.mas/cache/tool-outputs/{tool_name}_{timestamp}.txt
    ///                              消息内注入**相对路径**占位符（相对于 workspace 根）
    pub fn truncate(&self, tool_name: &str, output: &str) -> TruncatedOutput;
}

pub struct TruncatedOutput {
    /// 注入消息的截断后文本（含占位符）
    pub text: String,
    /// 完整输出的 workspace 绝对路径（用于 DB 记录/审计），Agent 不可见
    pub full_output_path: Option<PathBuf>,
    /// 注入消息中的相对路径，Agent 可直接用 Read 工具读取
    pub relative_path: Option<PathBuf>,
    /// 是否发生了截断
    pub was_truncated: bool,
}
```

**截断格式**（与 OpenCode 一致，但路径改为相对于 workspace 根目录的**相对路径**）：

```
[前半部分内容...]

... 12345 字符已截断 ...
完整输出已保存至: .mas/cache/tool-outputs/search_1704326400.txt
请使用 Read 工具按需读取该文件（支持 offset/limit），不要直接读取全部内容以节省上下文。

[后半部分内容...]
```

**路径设计理由**：

| 问题 | 错误做法 | 正确做法 |
|:---|:---|:---|
| Agent 的 Read 工具受沙箱限制，只能访问 workspace 内的路径 | 绝对路径 `/data/tool-outputs/xxx.txt` → 拒绝访问 | 相对路径 `.mas/cache/tool-outputs/xxx.txt` → workspace 内，合法 |
| 跨 conversation 隔离 | 全部放在同一目录 → 串数据 | `{workspace}/{conversation_id}/.mas/cache/` — 每个会话独立 workspace |
| LLM 理解 | 完整绝对路径 + 解释 | 相对路径，LLM 直接拼接到 Read 工具调用中，无需理解路径结构 |

**占位符设计要点**：
- 必须**告诉 LLM 可读的相对路径**，让它能用 Read 工具按需读取
- 必须**提示不要直接读取全部**——否则 LLM 可能用 Read 工具把完整文件再读回上下文，截断就白做了
- 保留首尾各一半内容，让 LLM 对输出有基本感知

**目录结构**（workspace 内）：

```
{workspace_root}/{conversation_id}/      ← session workspace 根目录
├─ .mas/
│   └─ cache/
│       └─ tool-outputs/                 ← 截断文件落盘位置
│            ├─ search_1704326400.txt
│            ├─ grep_1704326500.txt
│            └─ ...
└─ ...（项目文件）
```

- 有 workspace 时：落盘到 `{workspace}/{conversation_id}/.mas/cache/tool-outputs/`，消息内路径为 `.mas/cache/tool-outputs/{tool_name}_{timestamp}.txt`
- 纯内存模式：不落盘，直接截断 + "完整输出过长已丢弃" 占位符

---

## 6. LoopEngine 集成

### 6.1 改造后的 run_inner 流程

```rust
async fn run_inner(&self, session: &mut Session) -> anyhow::Result<LoopOutcome> {
    let max_turns = session.config.max_context_window;   // 默认 20（turn 数，不是 message 数）

    // ── 动态组装 system_prompt ──
    //     每次 run() 调用时组装一次（单次 run 内不变）
    let system_prompt = if let Some(ref store) = self.store {
        let injector = MemoryInjector::new(store.db().clone(), self.config.max_warm);
        let memory = injector.inject(session.tenant_id, session.user_id).await?;

        self.context_builder.build(
            &self.registry.tool_specs(),
            &memory.cold_records,
            &memory.warm_records,
            Some(session.last_user_message()),
        )
    } else {
        // 纯内存模式：无记忆注入，仅 base_prompt + 工具清单 + 任务锚点
        self.context_builder.build(&self.registry.tool_specs(), &[], &[], Some(session.last_user_message()))
    };

    // 替换 history 首条 system 消息
    session.set_system_prompt(&system_prompt);

    // ── 注入当前用户消息（本次 run 的输入）──
    //     load_from_db 加载的是历史消息，不含本次用户输入
    session.append_user_message(session.last_user_message());

    // ── 主循环 ──
    loop {
        let turn = session.budget.turns;
        self.event_sink.set_turn(turn);

        // LLM 推理
        let response = self.provider.chat_stream(session.history.as_openai()).await?;
        // ... 处理 assistant 消息，注入 history ...

        // 工具调度
        let tool_results = self.dispatch_tools(...).await?;
        for result in tool_results {
            // ── 工具输出截断 ──
            let truncated = self.output_truncator.truncate(
                &result.tool_name,
                &result.output,
            );
            session.history.append(truncated.as_message());  // 注入截断后的内容
            if let Some(ref store) = self.store {              // 落盘
                store.save_msg(...).await?;
            }
        }

        // ── 滑动窗口：按 turn 计数兜底裁剪 ──
        session.enforce_window(max_turns);

        // ... 终止判断 ...
    }
}
```

### 6.2 调用方（入口）使用方式

```rust
// 入口函数示例
pub async fn run_agent(
    engine: &LoopEngine,
    db: &DatabaseConnection,
    conversation_id: i64,
    user_message: String,
    is_new_conversation: bool,
) -> anyhow::Result<String> {
    let mut session = if is_new_conversation {
        Session::new(config, conversation_id, tenant_id, user_id)
    } else {
        // 从 DB 加载历史 → 滑动窗口
        Session::load_from_db(config, conversation_id, tenant_id, user_id, db).await?
    };

    engine.run(&mut session).await
}
```

---

## 7. LoopEngine 结构体变化

```rust
pub struct LoopEngine {
    provider: Box<dyn LlmProvider>,
    registry: ToolRegistry,
    hooks: HookEngine,
    store: Option<ConversationContext>,
    event_sink: Arc<dyn StreamEventSink>,
    config: LoopConfig,

    // ── 新增 ──
    /// 上下文组装器（持有 base_prompt 模板，不持有 DB 连接）
    context_builder: ContextBuilder,
    /// 工具输出截断器
    output_truncator: OutputTruncator,
}

/// 上下文相关配置
pub struct LoopConfig {
    /// 滑动窗口大小（热区保留的最大 turn 数），默认 20
    pub max_context_window: usize,
    /// 温记忆最大注入条数，默认 10
    pub max_warm_records: usize,
    /// 单次工具输出最大字节数，默认 51200（50KB）
    pub tool_output_max_bytes: usize,
}
```

---

## 8. 配置

```toml
[agent.context]
# 滑动窗口大小——热区最多保留几个 turn（一次 user→assistant 往返），默认 20
max-context-window = 20

# 温记忆最大注入条数，默认 10
max-warm-records = 10

# 单次工具输出最大字节数，超出截断 + 落盘，默认 51200（50KB）
tool-output-max-bytes = 51200
```

---

## 9. 实现步骤（一期）

| 步骤 | 内容 | 涉及文件 |
|:---:|:---|:---|
| 1 | Session 扩展：`load_from_db`（按 turn 两阶段查询）+ `enforce_window`（按 turn 计数裁剪） | `agent/session.rs` |
| 2 | ContextBuilder 实现：动态组装 system_prompt（工具清单生成 + 记忆占位） | `agent/context/mod.rs`(新)、`agent/context/builder.rs`(新) |
| 3 | MemoryInjector 实现：从冷/温二表加载记忆并格式化 | `agent/context/memory_injector.rs`(新) |
| 4 | OutputTruncator 实现：工具输出截断 + 落盘 + 占位符注入 | `agent/context/truncator.rs`(新) |
| 5 | LoopEngine 集成：注入 ContextBuilder + OutputTruncator + 改造 run_inner 流程 | `agent/loop_engine.rs`、`agent/mod.rs` |

步骤 1 是前提，步骤 2/3/4 可并行，步骤 5 是汇聚点。

---

## 10. 后向兼容：从滑动窗口迁移到 LLM 压缩

### 要改哪些东西

| 改动点 | 滑动窗口（当前） | LLM 压缩（未来） | 改造影响 |
|:---|:---|:---|:---|
| **DB schema** | 无变更 | `chat_messages` +`compressed` bool 标记 | 一个 migration：`ALTER TABLE ADD COLUMN` |
| **load_from_db** | 两阶段：取 distinct turn → 取消息 | 单阶段：取 `compressed=false` 的消息 + 加 `compressed_memory` 摘要注入 system_prompt | 替换 SQL 逻辑，但签名不变 |
| **enforce_window** | 按 turn 数裁剪 | 移除（不再主动丢弃消息） | 调用点删除即可 |
| **LoopEngine** | 持有 `ContextBuilder` + `OutputTruncator` | + 持有 `Compactor`（阈值 + LLM client + compression prompt） | 新增一个 struct 注入 |
| **run_inner** | 每轮后 `enforce_window()` | 每轮后 `maybe_compact()` | 替换一行调用 |
| **ContextBuilder** | base + tools + cold + warm + task_anchor | + `compressed_summary` 参数 | 加一个 `Option<String>` 参数 |
| **ConversationContext (store)** | save_msg / update_status | + `load_compressed_memory` / `save_compressed_memory` / `mark_messages_compressed` | 新增 3 个方法 |

### 改动评估

**耦合面极小。** 当前设计的核心接口（`Session::load_from_db`、`ContextBuilder::build`、`Session::enforce_window`）与未来压缩方案的对应接口（改签名不改语义）是直接可替换的。没有需要推倒重来的架构决策。

**具体来说：**

1. **DB 完全不冲突**：当前无 schema 变更，未来加 `compressed` 列是纯增量。现有消息 `compressed=false`（默认值），压缩后标记为 true，不会丢失任何已存储数据。

2. **Session 接口向前兼容**：`load_from_db` 现在的两阶段查询（`DISTINCT turn` + `IN`）未来改为 `WHERE compressed=false ORDER BY created_at ASC`——是 SQL 替换，不是接口重构。`enforce_window` 直接删除调用点即可（压缩模式不需要主动裁剪 in-memory history）。

3. **ContextBuilder 是递增的**：加一个 `compressed_summary: Option<&str>` 参数，当前调用传 `None`，未来改传 `Some(...)`。已有的冷/温记忆注入逻辑完全不变。

4. **LoopEngine 是注入式扩展**：当前持有 `context_builder` 和 `output_truncator`，未来加一个 `compactor: Option<Compactor>`。`None` 时行为不变。

5. **OutputTruncator 双向都适用**：滑动窗口需要截断防单条撑爆，压缩模式同样需要——压缩的是消息数量，不是单条体积。

### 唯一的跨模式不兼容点

`enforce_window` 的语义与压缩模式**互斥**：滑动窗口主动丢弃消息，压缩模式尽可能保留消息（交给 LLM 摘要）。这意味着：
- 切换时只需**删除 `session.enforce_window()` 调用** + **在每轮末尾换为 `compactor.maybe_compact()`**
- 两个调用不会同时存在

除此之外，所有已有代码都是压缩模式的必要前置——加载历史、组装 prompt、注入记忆、输出截断，压缩只是在消息数量维度的升级，不是替换。

**结论：好改。** 当前方案是压缩方案的真子集，不是互斥方案。

## 11. mem_hot 表处理

`mem_hot` 在上下文管理方案中被废弃（热区 = messages 滑动窗口，不需要额外缓存表）。

现有 `memory_write` / `memory_read` 工具的行为调整：

| 工具 | 当前行为 | 调整后 |
|:---|:---|:---|
| `memory_write` | 写入 `mem_hot` | 改为写入 `mem_warm`（`entity_id=user_id`, `entity_type="user"`, `expires_at=None`），跨会话可追溯 |
| `memory_read` | 读取 `mem_hot` | 改为读取 `mem_warm` + `mem_cold`（按 key 匹配），当前会话上下文由 messages 滑动窗口覆盖 |

后续可考虑直接废弃这两个工具，因为 LLM 自然语言对话能力已足够捕获上下文。

---

## 12. 数据流——上下文（system_prompt + messages）生命周期

以下以"已有 2 个 turn 的历史会话，执行第 3 个 turn"为例，锁定 `session.history.messages` 列表的变化。

```
时刻线
│
│  ┌─ 阶段 A：会话创建 ──────────────────────────────────────────────────────────────────┐
│  │                                                                                     │
│  │  Session::load_from_db(conversation_id)                     ┌─ ContextBuilder.build()│
│  │  ┌──────────────────────────────────────┐                  ┌───────────────────────┐ │
│  │  │ [0] system                           │                  │ 冷记忆 (mem_cold)      │ │
│  │  │     ← 原始 base_prompt（静态模板）     │                  │ 温记忆 (mem_warm, ≤10)│ │
│  │  ├──────────────────────────────────────┤   set_system_    │ 工具清单 (registry)    │ │
│  │  │ [1] user (turn=1)                    │   prompt()       │ 任务锚点 (user_msg)    │ │
│  │  │     "帮我分析项目架构"                 │ ───────────────► │ 安全策略               │ │
│  │  ├──────────────────────────────────────┤                  └───────────┬───────────┘ │
│  │  │ [2] assistant (turn=1)               │                              │             │
│  │  │     "好的,让我看看..." + tool_calls    │    替换 [0]                  │             │
│  │  ├──────────────────────────────────────┤   ◄──────────────────────────┘             │
│  │  │ [3] tool (turn=1)                    │                                            │
│  │  │     read_file → "[dependencies]..."   │  [0] system                               │
│  │  ├──────────────────────────────────────┤     ← 完整组装后的 system_prompt           │
│  │  │ [4] tool (turn=1)                    │     （已注入冷/温记忆+工具清单+任务锚点）      │
│  │  │     glob → "src/main.rs\nsrc/lib.rs"  │                                            │
│  │  ├══════════════════════════════════════┤                                            │
│  │  │ [5] user (turn=2)                    │  ← 从 DB 加载的历史消息                     │
│  │  │     "继续,看看数据库层"               │                                            │
│  │  ├──────────────────────────────────────┤                                            │
│  │  │ [6] assistant (turn=2)               │                                            │
│  │  │     "数据库层用的是 sea-orm..." (纯文本，无工具调用)│                                            │
│  │  └──────────────────────────────────────┘                                            │
│  │                                                                                     │
│  │  追加本次用户输入                                                                    │
│  │  ┌─ 新增 ─────────────────────────────────────────────────────────────────────────┐ │
│  │  │ [7] user (turn=3)                     ← 当前用户输入注入                         │ │
│  │  │     "数据库连接池是怎么配置的？"                                                 │ │
│  │  └────────────────────────────────────────────────────────────────────────────────┘ │
│  │   messages = [system, turn1×4, turn2×2, user(turn3)]  7 条，3 个 turn               │
│  └─────────────────────────────────────────────────────────────────────────────────────┘
│
│  ┌─ 阶段 B：主循环 Turn 3 ─────────────────────────────────────────────────────────────┐
│  │                                                                                     │
│  │  LLM 推理                                                                            │
│  │  ┌─ 新增 ─────────────────────────────────────────────────────────────────────────┐ │
│  │  │ [8] assistant (turn=3)                                                          │ │
│  │  │     "数据库层用的是 sea-orm..."                                                  │ │
│  │  │     tool_calls: [search("数据库连接池"), read_file("src/shared/db/connector.rs")]  │ │
│  │  └────────────────────────────────────────────────────────────────────────────────┘ │
│  │   messages = [0..7] + [8]         8 条，3 个 turn                                    │
│  │                                                                                     │
│  │  工具调度 → 截断 → 注入                                                               │
│  │  ┌─ 新增 ─────────────────────────────────────────────────────────────────────────┐ │
│  │  │ [9] tool (turn=3)                                                               │ │
│  │  │     search → 命中 ARCHITECTURE.md, 原始输出 512KB                                │ │
│  │  │     ┌──────────────────────────────────────────────────────────────────────┐    │ │
│  │  │     │ 截断! > 50KB                                                         │    │ │
│  │  │     │                                                                      │    │ │
│  │  │     │ 注入消息的实际内容:                                                    │    │ │
│  │  │     │ ┌─ 前 25KB: "## Architecture\nMAS采用单crate四模块架构..."              │    │ │
│  │  │     │ ├─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─│    │ │
│  │  │     │ │ ... 462,000 字节已截断 ...                                         │    │ │
│  │  │     │ │ 完整输出: .mas/cache/tool-outputs/search_xxx.txt             │    │ │
│  │  │     │ │ 请用 Read 工具按需读取（支持 offset/limit）                        │    │ │
│  │  │     │ ├─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─│    │ │
│  │  │     │ └─ 后 25KB: "## 模块依赖\nagent → shared\ngateway → shared..."        │    │ │
│  │  │     └──────────────────────────────────────────────────────────────────────┘    │ │
│  │  ├────────────────────────────────────────────────────────────────────────────────┤ │
│  │  │ [10] tool (turn=3)                                                              │ │
│  │  │     read_file →   2KB， 未触发截断                                              │ │
│  │  │     "use sea_orm::DatabaseConnection;\npub async fn connect()..."               │ │
│  │  └────────────────────────────────────────────────────────────────────────────────┘ │
│  │   messages = [0..8] + [9,10]       10 条，3 个 turn                                 │
│  │                                                                                     │
│  │  enforce_window(max_turns=20)                                                        │
│  │  ┌────────────────────────────────────────────────────────────────────────────────┐ │
│  │  │ distinct turns = {1,2,3} = 3 ≤ 20  →  不裁剪，全部保留                          │ │
│  │  └────────────────────────────────────────────────────────────────────────────────┘ │
│  │                                                                                     │
│  │  LLM 继续推理 → EndTurn (text, 无 tool_calls)                                        │
│  │  ┌─ 新增 ─────────────────────────────────────────────────────────────────────────┐ │
│  │  │ [11] assistant (turn=3)                                                         │ │
│  │  │     "总结：项目采用单crate四模块架构，数据库层基于 sea-orm..."                     │ │
│  │  └────────────────────────────────────────────────────────────────────────────────┘ │
│  │   messages = [0..10] + [11]        11 条，3 个 turn                                  │
│  │                                                                                     │
│  │  → run() 结束，11 条消息全部 save_msg() 落盘 DB                                      │
│  └─────────────────────────────────────────────────────────────────────────────────────┘
│
│  ┌─ 阶段 C：跨 run 恢复 ───────────────────────────────────────────────────────────────┐
│  │                                                                                     │
│  │  下次用户调用 → load_from_db(conversation_id)                                        │
│  │  ┌────────────────────────────────────────────────────────────────────────────────┐ │
│  │  │ 1. SELECT DISTINCT turn FROM chat_messages                                      │ │
│  │  │    WHERE conversation_id = A AND deleted_at IS NULL                             │ │
│  │  │    ORDER BY turn DESC LIMIT 20                                                  │ │
│  │  │    → turns = [3, 2, 1]                                                         │ │
│  │  │                                                                                │ │
│  │  │ 2. SELECT * FROM chat_messages                                                 │ │
│  │  │    WHERE conversation_id = A AND turn IN (1,2,3)                               │ │
│  │  │    ORDER BY turn ASC, created_at ASC                                            │ │
│  │  │    → 11 条消息                                                                  │ │
│  │  └────────────────────────────────────────────────────────────────────────────────┘ │
│  │                                                                                     │
│  │  → messages = [system(模板), msg1..msg11] ← 恢复至阶段 B 结束时的完整消息列表         │
│  │                                                                                     │
│  │  → 跳回阶段 A 后续：ContextBuilder 重建 system_prompt（重新注入冷/温记忆）               │
│  │  → 进入新的 turn 4                                                                   │
│  └─────────────────────────────────────────────────────────────────────────────────────┘
│
│  ┌─ 阶段 D：长会话窗口裁剪 ─────────────────────────────────────────────────────────────┐
│  │                                                                                     │
│  │  假设已完成 23 个 turn，messages 共 98 条                                             │
│  │                                                                                     │
│  │  enforce_window(max_turns=20)                                                        │
│  │  ┌────────────────────────────────────────────────────────────────────────────────┐ │
│  │  │ 从尾到头扫描 distinct turn: {23,22,21,...,1}                                     │ │
│  │  │ 保留最近 20 个 turn (4..23) → 92 条消息                                          │ │
│  │  │ 丢弃 turn 1,2,3 → 6 条消息（仅从内存丢弃，DB 中仍持久）                            │ │
│  │  └────────────────────────────────────────────────────────────────────────────────┘ │
│  │                                                                                     │
│  │  裁剪前:                   裁剪后:                                                   │
│  │  ┌────────────────────┐   ┌────────────────────┐                                   │
│  │  │ [0] system         │   │ [0] system         │  ← 始终保留                        │
│  │  │ [1] user (turn=1)  │   ├────────────────────┤                                   │
│  │  │ [2] assistant      │   │ [N] user (turn=4)  │                                   │
│  │  │ [3] tool           │   │ ... assistant      │                                   │
│  │  │ [4] tool           │   │ ... tool × N       │                                   │
│  │  │ ...                │   │ ...                │                                   │
│  │  │ [92] user (turn=23)│   │ [92] user (turn=23)│                                   │
│  │  │ [93] assistant     │   │ [93] assistant     │                                   │
│  │  │ [94..97] tool × 4  │   │ [94..97] tool × 4  │                                   │
│  │  └────────────────────┘   └────────────────────┘                                   │
│  │      98 条，23 turns           92 条，20 turns           (turn 1-3 的 6 条被裁剪)     │
│  └─────────────────────────────────────────────────────────────────────────────────────┘
│
▼ 时间
```
