# 步骤 1：create 请求支持 agent_id + 归属校验

> 文件：`src/shared/schema/chat.rs`、`src/shared/schema/serde_helpers.rs`、`src/gateway/handler/business/conversation.rs`
> 依赖：无（可并行于步骤 2）

---

## 目标

对话创建接口支持按会话绑定 agent：请求体新增 `agent_id`，落库到 `chat_conversations.agent_id`；返回体（`Conversation` DTO）暴露 `agent_id`。绑定前校验 agent 存在、启用、且归属（租户 + 个人 owner）匹配。

---

## 模块结构

```
src/
├── shared/schema/
│   ├── chat.rs        ← CreateConversationRequest + Conversation 增 agent_id
│   └── serde_helpers.rs  ← 复用既有 serialize_opt_snowflake_id（不新增）
└── gateway/handler/business/
    └── conversation.rs  ← create 改独立 async handler（归属校验 + 落库）
```

---

## 核心定义

```rust
// shared/schema/chat.rs
/// 创建对话请求（agent_id 可选：None = 不绑定，走现状装配）
#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateConversationRequest {
    pub title: String,
    pub model: String,
    pub system_prompt: Option<String>,
    /// 绑定 agent 定义 ID（ADR-032 决策 1：每个对话绑定一次；None = 未绑定）
    pub agent_id: Option<i64>,
}

/// Conversation 响应 DTO 暴露 agent_id（雪花 ID，序列化为 string）
pub struct Conversation {
    // ...既有字段...
    /// 绑定 agent 定义 ID（None = 未绑定）
    #[serde(serialize_with = "crate::shared::schema::serde_helpers::serialize_snowflake_id_opt")]
    #[schema(value_type = String)]
    pub agent_id: Option<i64>,
    // ...
}
// model_dto!(Conversation, ...) 字段清单追加 agent_id
```

`Conversation` 响应的 `agent_id: Option<i64>` 直接复用既有序列化 helper：

```rust
// Conversation 响应字段标注
#[serde(serialize_with = "crate::shared::schema::serde_helpers::serialize_opt_snowflake_id")]
#[schema(value_type = String)]
pub agent_id: Option<i64>,
```
（`serialize_opt_snowflake_id` 已存在于 [serde_helpers.rs](../../../src/shared/schema/serde_helpers.rs#L30-L44)，本计划不新增。）

```rust
// gateway/handler/business/conversation.rs
/// create 独立 async handler：
/// 1. 校验 agent_id → agent 存在、enabled、tenant_id==auth.tenant_id、owner_user_id∈{auth.user_id, 0}
///    （委托 shared/db 泛型查询 chat agent_defs；如上校验失败 → ApiError::Validation）
/// 2. 组装 ActiveModel（tenant_id/user_id 自 auth；agent_id=body.agent_id）
/// 3. operator::insert 落库，返回 Conversation DTO
pub async fn create_conversation(
    state: AppState,
    auth: AuthUser,
    body: CreateConversationRequest,
) -> Result<Conversation, ApiError> { ... }

/// 归属校验（供 handler 复用；query 走 AgentDef Entity 泛型，不 import 应用层）
async fn validate_agent_binding(db: &DatabaseConnection, agent_id: i64, auth: &AuthUser) -> anyhow::Result<()> { ... }
```

路由：将原 `Create` 声明式 endpoint 替换为 `Endpoint::new("/create", "POST", ... , handler).register(router)`（沿用本模块 Endpoint 框架，保留自动文档采集，ADR-031 先例）。

---

## 调用关系

```
POST /conversation/create
        │  body{ ..., agent_id }
        ▼
create_conversation (gateway/handler/business/conversation.rs)
        │  validate_agent_binding (存在/enabled/租户/owner)
        │  operator::insert(agent_id)
        ▼
Conversation DTO (含 agent_id)  ← 返回前端
```

---

## 设计要点

1. **create 改用独立 async handler**：既有声明式 `Create::new(make_active)` 的闭包签名是同步 `Fn(&AppState,&AuthUser,&B)->ActiveModel`（[view.rs](../../../src/gateway/handler/view.rs#L596-L636)），无法承载异步 DB 校验。agent 归属校验（存在/enabled/租户/owner）必须异步查询，故改独立 handler。这是本步骤的架构改动点。
2. **归属校验的产品理由**：绑定 agent 若越权（他人/他租户），运行期会错配或泄露该 agent 的 system_prompt/model。**必须在 create 立即拒绝（422）**而非静默降级，让用户一眼看到绑定失败原因。
3. **owner 白名单**：`owner_user_id == 0`（平台虚拟用户）的 agent 视为所有人可用；否则限定 `== auth.user_id`。`tenant_id` 必须与 auth 租户一致。若 agent 实际是租户共享资产（非个人 owner），本步先从严：仅个人 owner 或平台全局可绑，后续如需租户共享另立决策。
4. **雪花 ID 可空复用现成 helper**：`agent_id: Option<i64>` 直接复用既有 `serialize_opt_snowflake_id`，避免因可空字段新增平行序列化函数（复用决策树）。保留 ADR-015 精度语义。
5. `UpdateConversationRequest` 不加 agent_id（绑定一次属性，不改绑；ADR-032 决策 1「每个对话绑定一次」）。