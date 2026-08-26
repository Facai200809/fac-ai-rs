# 步骤 3：llm_providers / llm_models Entity + schema DTO + 数据层

> 文件：`src/shared/models/llm.rs`（新）、`src/shared/schema/llm.rs`（新）、`src/shared/models/mod.rs`、`src/shared/schema/mod.rs`、`src/shared/models/agent.rs`、`src/shared/models/chat.rs`、`src/shared/schema/agent.rs`、`src/shared/schema/chat.rs`
> 依赖：无（纯数据结构，可并行于步骤 1）

---

## 目标

建立两张新表的数据层：Entity（`models/llm.rs`）、schema DTO（`schema/llm.rs`）；并把 agent / conversation 的 model 参数从字符串改为 `model_id: i64`（ADR-033 决策 5）。此为步骤 4/5/7/8 的共同基座。

---

## 模块结构

```
src/shared/models/
├── mod.rs        ← pub mod llm;
├── llm.rs        ← LlmProvider / LlmModel Entity（新文件）
├── agent.rs      ← AgentModel.model: i64 → model_id: i64（改型）
└── chat.rs       ← ConversationModel.model: i64 → model_id: i64（改型）
src/shared/schema/
├── mod.rs        ← pub mod llm;
├── llm.rs        ← ProviderMeta/ModelMeta/Create/Update 请求/ModelOption（新文件）
├── agent.rs      ← AgentMeta.model → model_id: i64；Create/Update agent.model → model_id
└── chat.rs       ← Conversation.model → model_id: i64；create 请求 model → model_id
```

---

## 核心定义

```rust
// ── models/llm.rs ─────────────────────────────────────────────
/// llm_providers 表（承载多 LLM 源，api_key 只存密文）
entity_base_with_tenant!("llm_providers", {
    #[sea_orm(column_name = "name")]
    pub name: String,                    // 提供方名称
    #[sea_orm(column_name = "base_url")]
    pub base_url: String,                // 服务 base_url
    #[sea_orm(column_name = "provider")]
    pub provider: String,                // provider 适配名（openai/deepseek/...）
    #[sea_orm(column_name = "api_key_ciphertext")]
    pub api_key_ciphertext: String,      // RSA 公钥加密后的 base64 密文（绝不存明文）
});

/// llm_models 表（模型定义）
entity_base_with_tenant!("llm_models", {
    #[sea_orm(column_name = "model_name")]
    pub model_name: String,              // 模型名（如 deepseek-chat）
    #[sea_orm(column_name = "provider_id")]
    pub provider_id: i64,                // 关联 llm_providers.id
    #[sea_orm(column_name = "is_default")]
    pub is_default: bool,                // 全局默认兜底模型标记（仅唯一 true）
});

// ── schema/llm.rs ─────────────────────────────────────────────
/// 提供方 DTO（超管读写用；响应不含 api-key 明文）
#[derive(Serialize, Deserialize, Clone)]
pub struct ProviderMeta { pub id: i64, pub name: String, pub base_url: String, pub provider: String }
#[derive(Deserialize)]
pub struct CreateProviderRequest { pub name: String, pub base_url: String, pub provider: String, pub api_key: String /* 明文，仅入参；落库前加密 */ }
#[derive(Deserialize)]
pub struct UpdateProviderRequest { pub name: Option<String>, pub base_url: Option<String>, pub provider: Option<String>, pub api_key: Option<String> }

/// 模型 DTO
#[derive(Serialize, Deserialize, Clone)]
pub struct ModelMeta { pub id: i64, pub model_name: String, pub provider_id: i64, pub is_default: bool }
#[derive(Deserialize)]
pub struct CreateModelRequest { pub model_name: String, pub provider_id: i64 }
#[derive(Deserialize)]
pub struct UpdateModelRequest { pub model_name: Option<String>, pub provider_id: Option<i64> }

/// 登录用户可见的精简模型项（ADR-033 决策 4：仅三字段）
#[derive(Serialize)]
pub struct ModelOption { pub model_id: i64, pub model_name: String, pub provider_name: String }

// ── schema/agent.rs / chat.rs（改型）─────────────────────────
AgentMeta.model:  String  →  model_id: i64              // 雪花 ID
AgentCreate/UpdateRequest.model: String → model_id: Option<i64>  // 绑定时必填非空（ADR-032 决策 3）
Conversation.model: String → model_id: i64              // 雪花 ID
CreateConversationRequest.model: String → model_id: Option<i64>
```

---

## 调用关系

```
gateway/llm handler ──▶ schema::llm DTO ──▶ models::llm Entity ──▶ db reader/operator(泛型)
                                          （DTO 与 Model 互相转换）
```

---

## 设计要点

1. **表归属多租户**：`entity_base_with_tenant!` 自动带 `tenant_id`——LLM 源/模型属平台级资源，但复用既有多租户基建；超管跨租户读写（`SUPER_ADMIN_PATHS`），tenant 上归属由超管上下文填充。
2. **api-key 只存密文列 `api_key_ciphertext`**：Entity / DTO 均无明文字段；明文只作为创建/更新请求的入参字段，在 gateway 侧加密后落库，杜绝明文落库（ADR-033 决策 1）。
3. **model→model_id 全链路收敛**：agent / conversation 均改 `model_id: i64`（雪花串行列化，对齐 ADR-031/032 既有雪花处理），与 llm_models.id 外键对齐。既有字符串 model 的迁移数据由步骤 4 处理。
4. **精简 DTO `ModelOption` 独立**：不与完整 `ModelMeta` 共用字段枚举，避免登录用户端点误暴露 provider_id 等内部字段（最小暴露）。
5. **DTO/Entity 分离红线**：schema 只做纯结构 + 序列化，查询逻辑走 `shared/db` 泛型；此步仅建模，CRUD 在步骤 7/8 落地。

**验收**：`models/llm.rs` 与 `schema/llm.rs` 编译通过；`AgentMeta.model_id` / `Conversation.model_id` 改型后全项目引用点同步（编译期强制）；相关依赖模块调用点适配。