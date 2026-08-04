# 步骤 4：Session 管理、持久化策略与数据模型改造

> 文件：`src/agent/session.rs` + `src/shared/db/agent_store.rs`（新增）+ `src/shared/models/`（改造）+ `src/shared/schema/`（改造）+ 新增迁移
> 依赖：[步骤 1](./01-core-types.md)（Message、ConversationHistory 来自 shared/schema/chat；ToolContext 来自 agent/tool）
>
> **本步骤是 master-loop 大改造的核心**：数据模型从占位走向业务驱动、引入 ConversationContext 持久化体系、Session 重构为可选持久化模式。

---

## 目标

1. 管理一次完整的 agent 会话：持有对话历史、追踪预算消耗（轮次 + 成本）、提供工具执行上下文
2. 建立 agent 层唯一的持久化入口（`shared/db/agent_store.rs`），通过 conversation_id 自动解析身份
3. 数据模型从占位结构改造为产品级结构（chat_conversations / chat_messages / agent_tool_executions / memory 三层表）

**关键设计决策**（对齐 [方案决策 2.4~2.7](../../design/master-loop-方案决策.md)）：
- Session 的 `conversation_id` 是 `Option<i64>`——有值时启用持久化，无值时纯内存运行（测试场景）
- agent 层通过 `ConversationContext` 持久化，只传 conversation_id，不手动传 tenant_id / user_id
- LoopEngine 持有 `Option<ConversationContext>`：运行中实时持久化消息和工具执行审计

---

## 4.1 数据模型改造：从占位走向业务驱动

> **核心理念**：之前的数据模型全部是占位结构，字段按 CRUD 模板生成，没有考虑 agent 运行时的真实需求。从本步骤开始，数据模型围绕 agent 实际业务场景重新设计。

### 4.1.1 chat_conversations：补充运行时控制字段

现有字段（占位）：user_id / title / model / system_prompt。

缺失的是 agent 运行时必须的预算控制和状态追踪：

```sql
ALTER TABLE chat_conversations
  ADD COLUMN status          VARCHAR NOT NULL DEFAULT 'active',  -- 会话生命周期状态
  ADD COLUMN max_turns       INTEGER NOT NULL DEFAULT 50,        -- 轮次上限
  ADD COLUMN max_cost_usd    DOUBLE  NOT NULL DEFAULT 5.0,       -- 成本上限
  ADD COLUMN total_turns     INTEGER NOT NULL DEFAULT 0,         -- 累计轮次
  ADD COLUMN total_cost_usd  DOUBLE  NOT NULL DEFAULT 0.0;       -- 累计成本
```

| 字段 | 类型 | 默认值 | 说明 |
|------|------|--------|------|
| `status` | VARCHAR | `'active'` | `active` → `running` → `completed` / `stopped` / `error` |
| `max_turns` | INT | `50` | 每个对话可覆盖全局默认值 |
| `max_cost_usd` | DOUBLE | `5.0` | 每个对话可覆盖全局默认值 |
| `total_turns` | INT | `0` | ConversationContext 每轮 CAP 检查后更新 |
| `total_cost_usd` | DOUBLE | `0.0` | ConversationContext 每轮 CAP 检查后更新 |

### 4.1.2 chat_messages：补充轮次标记

现有字段（基本可用）：conversation_id / role / content(JSONB) / token_count。

```sql
ALTER TABLE chat_messages
  ADD COLUMN turn INTEGER;  -- 轮次号（nullable，system prompt 不归属任何轮次）
```

> turn 字段让「第 N 轮的 assistant 消息 + tool_result」可以作为一个完整单元回溯，对工具执行审计和上下文窗口管理至关重要。

### 4.1.3 agent_tool_executions：新建表

结构化工具执行审计表，不复用 sys_agent_logs（见 [方案决策 2.5](../../design/master-loop-方案决策.md)）。

```sql
CREATE TABLE agent_tool_executions (
  id              BIGINT PRIMARY KEY,           -- 雪花 ID
  tenant_id       BIGINT NOT NULL,               -- 租户隔离
  conversation_id BIGINT NOT NULL,               -- 关联对话
  turn            INTEGER NOT NULL,              -- 轮次号
  tool_name       VARCHAR(255) NOT NULL,         -- 工具名称
  tool_use_id     VARCHAR(255),                  -- LLM 分配的调用 ID
  args            JSONB,                         -- 调用参数
  result_summary  TEXT,                          -- 结果摘要（截断至 4KB）
  is_error        BOOLEAN NOT NULL DEFAULT FALSE,-- 是否为可恢复错误
  denied_by_hook  VARCHAR(255),                  -- 被 Hook 拦截时记录 Hook 名称
  duration_ms     BIGINT,                        -- 执行耗时（毫秒）
  created_at      BIGINT NOT NULL,               -- 创建时间
  updated_at      BIGINT NOT NULL,
  deleted_at      BIGINT                         -- 软删除
);

CREATE INDEX idx_tool_exec_conv ON agent_tool_executions (conversation_id);
CREATE INDEX idx_tool_exec_conv_turn ON agent_tool_executions (conversation_id, turn);
```

> 这是产品级可观测性的基础：支持按 conversation 回放完整执行轨迹、按工具统计成功率、按耗时分析瓶颈。hook 是决策层，这张表是事实层。

### 4.1.4 memory 三层表：从占位走向语义分层

现有 cold / warm / hot 三张表字段完全相同（entity_id / entity_type / key / value），仅靠表名区分。这是典型的占位设计——三层记忆的区别没有体现到字段层面。

重新定义三层记忆的语义边界：

| 层 | 语义 | 写入时机 | 读取时机 | 关键变化 |
|----|------|---------|---------|---------|
| **cold（冷区）** | 长期用户画像 | 对话结束后由 agent 提炼写入 | 新对话初始化时注入 system prompt | 新增 `source_conversation_id`（来源溯源）、`confidence`（置信度） |
| **warm（温区）** | 近期会话摘要 | 对话结束后写入摘要 | 新对话初始化时作为上下文 | 新增 `source_conversation_id`、`expires_at`（过期时间） |
| **hot（热区）** | 当前会话临时态 | 对话进行中按需写入 | 同一对话内读取 | 从 `entity_id + entity_type` 多态关联改为直接绑定 `conversation_id` |

```sql
-- mem_cold / mem_warm 新增字段
ALTER TABLE mem_cold ADD COLUMN source_conversation_id BIGINT;
ALTER TABLE mem_cold ADD COLUMN confidence DOUBLE NOT NULL DEFAULT 0.5;

ALTER TABLE mem_warm ADD COLUMN source_conversation_id BIGINT;
ALTER TABLE mem_warm ADD COLUMN expires_at BIGINT;

-- mem_hot 关联键变更：去掉 entity_id + entity_type，新增 conversation_id
-- 通过新增列 + 数据迁移实现，不删旧列
ALTER TABLE mem_hot ADD COLUMN conversation_id BIGINT;
CREATE INDEX idx_mem_hot_conv ON mem_hot (conversation_id);
```

> 关键变化：hot 层从 `entity_id + entity_type` 多态关联改为直接绑定 `conversation_id`——热区记忆的生命周期与对话一致，对话结束即过期，不属于用户长期数据。cold / warm 层仍按 `entity_id + entity_type`（`"user"` / `"group"`）绑定用户或组。

### 4.1.5 迁移文件

新增 `src/migration/m20260804_000001_agent_runtime_tables.rs`，将上述所有表结构变更合为一个迁移文件。

### 4.1.6 Entity 同步（shared/models/）

```rust
// shared/models/chat.rs — conversation Entity
entity_base_with_tenant!("chat_conversations", {
    user_id: i64,
    title: String,
    model: String,
    system_prompt: Option<String>,
    status: String,            // 新增
    max_turns: i32,            // 新增
    max_cost_usd: f64,         // 新增
    total_turns: i32,          // 新增
    total_cost_usd: f64,       // 新增
});

// shared/models/chat.rs — message Entity
entity_base_with_tenant!("chat_messages", {
    conversation_id: i64,
    role: String,
    content: Json,
    token_count: Option<i32>,
    turn: Option<i32>,         // 新增
});

// shared/models/agent.rs — 新建文件
entity_base_with_tenant!("agent_tool_executions", {
    conversation_id: i64,
    turn: i32,
    tool_name: String,
    tool_use_id: Option<String>,
    args: Option<Json>,
    result_summary: Option<String>,
    is_error: bool,
    denied_by_hook: Option<String>,
    duration_ms: Option<i64>,
});
```

### 4.1.7 schema DTO 同步（shared/schema/）

Conversation DTO 增加对应字段，MessageRecord 增加 turn 字段，新建 ToolExecution DTO。

会话状态枚举：

```rust
/// 会话生命周期状态
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ConversationStatus {
    Active,
    Running,
    Completed,
    Stopped,
    Error,
}
```

---

## 4.2 agent_store 模块设计

> 对齐 [方案决策 2.4](../../design/master-loop-方案决策.md)。

放在 `src/shared/db/agent_store.rs`，归属 DB 层。agent_store 是 agent 层唯一的持久化入口，对 agent 层完全屏蔽 sea-orm 细节。

### 4.2.1 conversation_id 自动身份解析

agent 调用持久化函数时只传 `conversation_id`，不传 `tenant_id` / `user_id`。agent_store 内部负责从 conversation 记录解析出身份信息：

```
agent 调用                              agent_store 内部
──────────                              ──────────────
save_msg(conv_id, msg)              →   resolve(conv_id) → tenant_id
                                         组装 Message ActiveModel（tenant_id 自动填充）
                                         operator::insert

save_tool_execution(conv_id, ...)   →   resolve(conv_id) → tenant_id
                                         组装 ToolExecution ActiveModel
                                         operator::insert

save_memory(conv_id, key, value)    →   resolve(conv_id) → (tenant_id, user_id)
                                         entity_type = "user"
                                         entity_id   = user_id    ← 自动转换
                                         组装 Memory ActiveModel
                                         operator::insert
```

不同持久化操作对身份的依赖程度不同：

| 操作 | 需要的身份 | 说明 |
|------|-----------|------|
| `save_msg` | tenant_id | message 表自身存 conversation_id，tenant_id 从 conversation 记录带入 |
| `save_tool_execution` | tenant_id | 同上，审计表自身存 conversation_id |
| `save_memory` | tenant_id + user_id | memory 表按用户绑定，需 conversation_id → user_id 转换 |
| `update_status` / `update_title` | 无（只需 conv_id） | 直接 UPDATE WHERE id = conv_id |

### 4.2.2 ConversationContext 一次性解析

为避免每次 save 都查一次 conversation 记录，agent_store 在 LoopEngine 初始化时（conversation_id 存在时）创建一个 `ConversationContext`，一次性解析并缓存身份信息：

```rust
// src/shared/db/agent_store.rs

use sea_orm::DatabaseConnection;
use crate::shared::schema::chat::Message;

/// conversation 身份上下文（LoopEngine 初始化时创建一次，后续复用）
///
/// 这是 agent 层唯一的持久化入口。LoopEngine 持有 Option<ConversationContext>：
/// 有值时所有持久化走 context，无值时跳过。
pub struct ConversationContext {
    db: DatabaseConnection,
    conversation_id: i64,
    tenant_id: i64,
    user_id: i64,
}

impl ConversationContext {
    /// 根据 conversation_id 查询身份（一次性 DB 查询）
    ///
    /// 从 chat_conversations 记录中读取 tenant_id 和 user_id，后续复用。
    pub async fn new(db: DatabaseConnection, conv_id: i64) -> anyhow::Result<Self>;

    /// 保存消息（使用缓存的 tenant_id + conversation_id）
    ///
    /// 内部组装 message ActiveModel，role / content / turn 由调用方提供。
    pub async fn save_msg(&self, msg: &Message, turn: Option<i32>) -> anyhow::Result<()>;

    /// 保存工具执行记录
    ///
    /// args / result_summary 会被截断到合理长度（4KB）。
    pub async fn save_tool_execution(
        &self,
        turn: i32,
        tool_name: &str,
        tool_use_id: Option<&str>,
        args: &serde_json::Value,
        result_summary: &str,
        is_error: bool,
        denied_by_hook: Option<&str>,
        duration_ms: i64,
    ) -> anyhow::Result<()>;

    /// 保存记忆（自动使用 user_id 作为 entity_id）
    ///
    /// 写入 mem_hot 表（当前会话临时态），按 conversation_id 绑定。
    pub async fn save_memory(&self, key: &str, value: &str) -> anyhow::Result<()>;

    /// 更新对话状态（status / total_turns / total_cost_usd）
    pub async fn update_status(&self, status: &str, turns: i32, cost: f64) -> anyhow::Result<()>;

    /// 更新对话标题（agent 运行中自动提炼）
    pub async fn update_title(&self, title: &str) -> anyhow::Result<()>;
}
```

### 4.2.3 agent_store 内部实现

```rust
// src/shared/db/agent_store.rs 内部

use crate::shared::db::operator;
use crate::shared::models::chat::{conversation, message};
use crate::shared::models::agent::tool_execution;
use crate::shared::models::base;

impl ConversationContext {
    pub async fn new(db: DatabaseConnection, conv_id: i64) -> anyhow::Result<Self> {
        let conv = conversation::Entity::find_by_id(conv_id)
            .one(&db)
            .await?
            .ok_or_else(|| anyhow::anyhow!("conversation {conv_id} 不存在"))?;

        Ok(Self {
            db,
            conversation_id: conv_id,
            tenant_id: conv.tenant_id,
            user_id: conv.user_id,
        })
    }

    pub async fn save_msg(&self, msg: &Message, turn: Option<i32>) -> anyhow::Result<()> {
        let active = message::ActiveModel {
            tenant_id: sea_orm::Set(self.tenant_id),
            conversation_id: sea_orm::Set(self.conversation_id),
            role: sea_orm::Set(role_to_string(&msg.role)),
            content: sea_orm::Set(serde_json::to_value(&msg.content)?),
            token_count: sea_orm::Set(None),
            turn: sea_orm::Set(turn),
            id: sea_orm::Unset,
            created_at: sea_orm::Unset,
            updated_at: sea_orm::Unset,
            deleted_at: sea_orm::Unset,
        };
        operator::insert(&self.db, active).await?;
        Ok(())
    }

    // save_tool_execution / save_memory / update_status / update_title 类似
}
```

---

## 4.3 Workspace 隔离策略

### 约定

每个 conversation 独占一个 workspace 子目录（对齐 [方案决策 2.6](../../design/master-loop-方案决策.md)）：

```
{workspace_root}/           ← 配置项 [agent] workspace
  ├── conv-1234567890/      ← conversation_id = 1234567890
  │   ├── test.csv
  │   ├── output.json
  │   └── scripts/
  ├── conv-1234567891/      ← 另一个对话
  │   └── ...
  └── shared/               ← 跨对话共享的只读资源（未来扩展）
```

### 派生规则

```rust
/// workspace 隔离路径：{workspace_root}/conv-{conversation_id}/
fn derive_workspace(root: &Path, conversation_id: i64) -> PathBuf {
    root.join(format!("conv-{conversation_id}"))
}
```

### 生命周期

- **Session 创建时**：目录不存在则自动创建（`tokio::fs::create_dir_all`）
- **Session 运行中**：工具（read_data / write_data / run_script）的路径边界检查以此为根
- **Conversation 删除时**（未来）：清理对应目录

> 纯内存模式（conversation_id = None）时，workspace 派生为临时目录 `{workspace_root}/tmp-{session_id}/`。

---

## 4.4 SessionConfig（会话配置）

```rust
use std::path::PathBuf;

/// 会话启动配置
///
/// 由上层（agent run 命令 / gateway）从 AppConfig + DB Conversation 记录组装。
/// Session 消费此配置后，根据 conversation_id 派生出隔离 workspace 路径。
#[derive(Debug, Clone)]
pub struct SessionConfig {
    /// System prompt（注入 LLM 首条 system 消息）
    pub system_prompt: String,

    /// workspace 根目录（运行时拼接 conversation_id 得到隔离路径）
    pub workspace_root: PathBuf,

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
            workspace_root: PathBuf::from("./workspace"),
            max_turns: 50,
            max_cost_usd: 5.0,
            tool_timeout_secs: 30,
        }
    }
}
```

---

## 4.5 Budget（预算追踪）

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
    pub fn is_within(&self) -> bool { ... }

    /// 累加一轮 + 成本
    pub fn consume(&mut self, cost: f64) { ... }
}
```

---

## 4.6 Session（会话状态）

```rust
use uuid::Uuid;
use std::path::PathBuf;

use crate::agent::tool::ToolContext;
use crate::shared::schema::chat::{ConversationHistory, Message};

/// 一次 agent 会话的完整状态
///
/// Session 是纯内存对象，不持有 DB 连接。持久化由 LoopEngine 通过
/// ConversationContext 完成（当 conversation_id 存在时）。
pub struct Session {
    /// 运行时唯一标识（UUID，用于日志追踪，与 conversation_id 不同）
    pub id: String,

    /// 关联的数据库 Conversation ID（雪花 ID）
    ///
    /// 有值时启用持久化（消息/审计/状态通过 ConversationContext 落盘）。
    /// 无值时纯内存运行（测试场景）。
    pub conversation_id: Option<i64>,

    /// 租户 ID（多租户隔离 + memory 工具 scope）
    pub tenant_id: i64,

    /// 发起用户 ID（memory 工具按此 scope：entity_type = "user", entity_id = user_id）
    pub user_id: i64,

    /// 会话配置
    pub config: SessionConfig,

    /// 对话历史
    pub history: ConversationHistory,

    /// 预算追踪
    pub budget: Budget,

    /// 隔离 workspace 路径（由 workspace_root + conversation_id 派生）
    pub workspace: PathBuf,
}

impl Session {
    /// 创建产品级会话（关联 DB Conversation）
    ///
    /// - 自动生成 UUID 作为运行时追踪 ID
    /// - 自动派生隔离 workspace 路径：`{workspace_root}/conv-{conversation_id}/`
    pub fn new(
        config: SessionConfig,
        conversation_id: i64,
        tenant_id: i64,
        user_id: i64,
    ) -> Self {
        let id = Uuid::new_v4().to_string();
        let workspace = derive_workspace(&config.workspace_root, conversation_id);
        // ...
    }

    /// 创建纯内存会话（测试场景，不关联 DB）
    ///
    /// - conversation_id = None
    /// - workspace 派生为临时目录：`{workspace_root}/tmp-{session_id}/`
    pub fn new_in_memory(config: SessionConfig, tenant_id: i64, user_id: i64) -> Self {
        let id = Uuid::new_v4().to_string();
        let workspace = config.workspace_root.join(format!("tmp-{id}"));
        // ...
    }

    /// 确保隔离 workspace 目录存在（Session 创建后调用一次）
    pub async fn ensure_workspace(&self) -> anyhow::Result<()> { ... }

    /// 追加消息到历史
    pub fn append(&mut self, msg: Message) { ... }

    /// 消费一轮预算
    pub fn consume_turn(&mut self, cost: f64) { ... }

    /// 预算是否耗尽
    pub fn is_budget_exhausted(&self) -> bool { ... }

    /// 构造工具执行上下文
    ///
    /// ToolContext 携带隔离 workspace 路径和身份信息。
    pub fn tool_context(&self) -> ToolContext {
        ToolContext {
            session_id: self.id.clone(),
            conversation_id: self.conversation_id,
            tenant_id: self.tenant_id,
            user_id: self.user_id,
            workspace: self.workspace.clone(),
            turn: self.budget.turns,
        }
    }
}
```

---

## 4.7 ToolContext 扩展（步骤 1 同步调整）

ToolContext 需要增加身份字段，以支持 memory 工具（步骤 8）的多租户/多用户 scope（对齐 [方案决策 2.6](../../design/master-loop-方案决策.md)）：

```rust
// src/agent/tool/trait.rs

/// 工具执行时的运行时上下文
#[derive(Debug, Clone)]
pub struct ToolContext {
    /// 当前 session 运行时 ID（UUID）
    pub session_id: String,

    /// 关联的 Conversation ID（雪花 ID，None 表示纯内存模式）
    pub conversation_id: Option<i64>,

    /// 租户 ID（memory / DB 相关工具按此隔离）
    pub tenant_id: i64,

    /// 发起用户 ID（memory 工具按此 scope）
    pub user_id: i64,

    /// 隔离 workspace 路径（当前 conversation 的沙箱目录）
    pub workspace: PathBuf,

    /// 当前轮次号（用于预算追踪）
    pub turn: usize,
}
```

> **影响范围**：ToolContext 的构造仅在 `Session::tool_context()` 中，现有 mock 测试需同步更新字段。Tool trait 接口（`call` 方法签名）不变。

---

## 4.8 Session 与 ConversationContext 的协作

Session 和 ConversationContext 是两个独立的对象，各自职责清晰：

```
┌─────────────────────────────────────────────────────────────┐
│  Session（纯内存状态容器）                                     │
│                                                               │
│  · 持有对话历史（ConversationHistory）                        │
│  · 追踪预算（Budget）                                         │
│  · 提供工具上下文（ToolContext）                               │
│  · 不持有 DB 连接                                             │
└─────────────────────────────────────────────────────────────┘

┌─────────────────────────────────────────────────────────────┐
│  ConversationContext（持久化执行者）                           │
│                                                               │
│  · 持有 DB 连接 + 缓存的身份（tenant_id / user_id）           │
│  · save_msg / save_tool_execution / save_memory              │
│  · update_status / update_title                              │
│  · 只在 conversation_id 存在时创建                            │
└─────────────────────────────────────────────────────────────┘

LoopEngine 持有 Option<ConversationContext>：
  Some(ctx) → 每轮结束后调 ctx.save_msg() 等持久化
  None      → 纯内存运行，持久化全部跳过
```

---

## 4.9 Session 生命周期（完整产品级流程）

```
┌──────────────────────────────────────────────────────────────────────┐
│  上层（agent run 命令 / gateway handler）                              │
│                                                                        │
│  1. 创建 DB 连接（DatabaseConnection）                                 │
│                                                                        │
│  2. INSERT chat_conversations → 得到 conversation_id                   │
│     → status = 'active'                                                │
│                                                                        │
│  3. 创建 ConversationContext::new(db, conversation_id)                 │
│     → 一次性查询 tenant_id + user_id                                   │
│                                                                        │
│  4. UPDATE chat_conversations SET status = 'running'                   │
│                                                                        │
│  5. 组装 SessionConfig（DB 字段 + AppConfig 的 workspace_root）         │
│                                                                        │
│  6. Session::new(config, conversation_id, tenant_id, user_id)          │
│     → 自动派生 workspace = workspace_root/conv-{id}/                   │
│                                                                        │
│  7. session.ensure_workspace().await  ← 创建隔离目录                    │
│                                                                        │
│  8. LoopEngine::new(provider, registry, hooks, Some(ctx))              │
│                                                                        │
│  9. engine.run(&mut session, user_input)                               │
│     │                                                                   │
│     │  每轮：                                                           │
│     │  ├── provider.chat(&session.history, &specs)    ← REASON         │
│     │  ├── session.append(response.to_message())                       │
│     │  ├── ctx.save_msg(&msg, Some(turn))            ← 实时落盘        │
│     │  ├── session.consume_turn(response.cost_usd)                     │
│     │  │                                                               │
│     │  ├── dispatch_tools(&response.tool_calls, &ctx2)                 │
│     │  │   └── 每次工具执行 → ctx.save_tool_execution(...)  ← 审计落盘 │
│     │  │                                                               │
│     │  ├── session.append(Message::tool_result(&result))               │
│     │  ├── ctx.save_msg(&result_msg, Some(turn))      ← 实时落盘       │
│     │  │                                                               │
│     │  └── ctx.update_status("running", turns, cost) ← CAP 状态同步   │
│     │                                                                   │
│     └── 返回 LoopOutcome（Completed / BudgetExhausted）                │
│                                                                        │
│ 10. ctx.update_status(                                                │
│       "completed" | "budget_exhausted",                               │
│       session.budget.turns,                                           │
│       session.budget.cost_usd                                         │
│     )                                                                  │
│                                                                        │
│ 11. （可选）agent 运行中自动提炼标题 → ctx.update_title("...")         │
└──────────────────────────────────────────────────────────────────────┘
```

### 纯内存模式（测试场景）

```
上层（测试代码）：
  1. Session::new_in_memory(config, tenant_id, user_id)
     → conversation_id = None
     → workspace = workspace_root/tmp-{session_id}/

  2. LoopEngine::new(provider, registry, hooks, None)
     → store = None

  3. engine.run(&mut session, user_input)
     → 所有 ctx.save_* / ctx.update_* 调用被跳过
     → 只跑内存中的 reason → tool → feedback 循环
```

### 从 DB 加载（断点续跑，未来扩展）

```
上层：
  1. SELECT * FROM chat_conversations WHERE id = ?
  2. SELECT * FROM chat_messages WHERE conversation_id = ? → 重建 ConversationHistory
  3. ConversationContext::new(db, conv_id)
  4. Session::from_conversation(conv, messages, workspace_root)
     → budget 从 total_turns / total_cost_usd 恢复
  5. LoopEngine::new(..., Some(ctx))
  6. engine.run(&mut session, ...)  ← 继续未完成的对话
```

> 当前阶段不实现断点续跑，但 Session 设计已为其预留——只需增加 `Session::from_conversation()` 工厂方法。

---

## 4.10 调用关系

```
agent run 命令入口（步骤 9 集成）：
  │
  ├── db = DatabaseConnection::from_config(&cfg)
  ├── INSERT chat_conversations → conversation_id
  ├── ctx = ConversationContext::new(db, conversation_id)
  │
  ├── Session::new(
  │       SessionConfig { workspace_root, ... },
  │       conversation_id,
  │       tenant_id,                           // ctx.tenant_id
  │       user_id,                             // ctx.user_id
  │   )
  │
  ├── session.ensure_workspace().await
  │
  └── LoopEngine::new(provider, registry, hooks, Some(ctx))
        │
        ├── provider.chat(&session.history, &specs)
        ├── session.append(response.to_message())
        ├── ctx.save_msg(&msg, turn)              ← 持久化
        ├── session.consume_turn(response.cost_usd)
        │
        ├── dispatch_tools(&calls, &ctx)
        │   └── 每次执行 → ctx.save_tool_execution(...)  ← 审计
        │
        ├── session.append(Message::tool_result(&result))
        ├── ctx.save_msg(&result_msg, turn)       ← 持久化
        │
        └── session.is_budget_exhausted() → 决定终止

LoopEngine 结束后：
  │
  └── ctx.update_status("completed", turns, cost)  ← 最终状态同步
```

---

## 4.11 设计要点

1. **Session 是纯内存状态容器，ConversationContext 是持久化执行者**：两者职责分离。Session 管理对话历史和预算，不持有 DB 连接；ConversationContext 持有 DB 连接和缓存的身份，负责所有持久化操作。

2. **conversation_id 是可选的**：有值时通过 ConversationContext 实时持久化，无值时纯内存运行。这让 LoopEngine 的同一套代码既能跑产品级场景，又能跑轻量测试。

3. **Agent 只调高层函数，不做关联查询**：ConversationContext 内部根据 conversation_id 自动解析 tenant_id / user_id，agent 层完全不接触 sea-orm。

4. **conversation_id 是核心关联键**：Session 通过 `conversation_id` 关联 DB 记录、workspace 目录、消息日志、工具执行审计。所有 agent 产出物都能追溯回具体对话。

5. **workspace 按约定隔离**：`{root}/conv-{id}/` 不需要 DB 存储路径，派生即可。不同对话的脚本文件、数据文件物理隔离，避免互相覆盖。

6. **Budget 双写**：Budget 是 Session 的内存状态（实时查询），ConversationContext 每轮更新 DB（`total_turns` / `total_cost_usd`）。查询效率（内存）与持久化（DB）兼顾。

7. **数据模型从占位走向业务驱动**：chat_conversations 补运行时控制字段、chat_messages 补轮次标记、agent_tool_executions 新建审计表、memory 三层表语义分层——全部围绕 agent 实际运行场景设计。

8. **ToolContext 扩展是前置改动**：步骤 1 已实现的 `ToolContext` 需增加 `conversation_id` / `tenant_id` / `user_id` 三个字段。实现步骤 4 时一并完成。

---

## 4.12 文件清单

| 文件 | 动作 | 说明 |
|------|------|------|
| `src/agent/session.rs` | 改造 | SessionConfig + Budget + Session（conversation_id 改 Option） |
| `src/agent/tool/trait.rs` | 改造 | ToolContext 增加 conversation_id / tenant_id / user_id |
| `src/shared/db/agent_store.rs` | **新增** | ConversationContext + 持久化高层函数 |
| `src/shared/db/mod.rs` | 改造 | 登记 `pub mod agent_store;` |
| `src/shared/models/chat.rs` | 改造 | conversation Entity +5 字段；message Entity +1 字段 |
| `src/shared/models/agent.rs` | **新增** | agent_tool_executions Entity |
| `src/shared/models/memory.rs` | 改造 | mem_cold/warm +2 字段；mem_hot +conversation_id |
| `src/shared/models/mod.rs` | 改造 | 登记 `pub mod agent;` |
| `src/shared/schema/chat.rs` | 改造 | Conversation DTO +5 字段；MessageRecord +turn；ConversationStatus 枚举 |
| `src/shared/schema/agent.rs` | **新增** | ToolExecution DTO |
| `src/shared/schema/mod.rs` | 改造 | 登记 `pub mod agent;` |
| `src/migration/m20260804_000001_agent_runtime_tables.rs` | **新增** | 增量迁移：ALTER + CREATE TABLE |
| `src/migration/mod.rs` | 改造 | 登记新迁移 |
| `src/test/unit/session.rs` | 改造 | 同步更新测试（conversation_id 改 Option、增加纯内存模式测试） |
| `src/test/unit/agent_store.rs` | **新增** | ConversationContext 测试 |

---

## 4.13 对后续步骤的影响

| 步骤 | 影响 |
|------|------|
| **步骤 1**（ToolContext） | ToolContext 增加身份字段——实现步骤 4 时一并改 |
| **步骤 6**（LoopEngine） | LoopEngine 持有 `Option<ConversationContext>`，循环中实时持久化 |
| **步骤 8**（memory 工具） | `memory_read` / `memory_write` 从 `ToolContext` 获取身份，调 agent_store 高层函数 |
| **步骤 9**（集成） | `agent run` 命令需先创建 DB 连接 + Conversation 记录 + ConversationContext |
