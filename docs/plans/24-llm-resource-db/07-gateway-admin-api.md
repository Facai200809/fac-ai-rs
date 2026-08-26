# 步骤 7：超管 provider/model CRUD + set-default（gateway）

> 文件：`src/gateway/handler/business/llm.rs`（新）、`src/gateway/handler/business/mod.rs`、`src/gateway/router.rs`、`src/gateway/middleware/auth.rs`
> 依赖：[步骤 1](./01-rsa-crypto.md)、[步骤 3](./03-entities-data-layer.md)、[步骤 4](./04-migration.md)、[步骤 6](./06-provider-from-endpoint.md)

---

## 目标

为 `llm_providers` / `llm_models` 提供**仅超级管理员**的详细读写接口；provider 创建/更新时 gateway 用**公钥**加密 api-key 后落库；提供 `set default model` 接口（同事务先清后置，ADR-033 决策 3/6）。

---

## 模块结构

```
src/gateway/
├── handler/business/llm.rs   ← 新增：Namespace 承载 provider/model 超管 CRUD + set-default
├── handler/business/mod.rs   ← 登记 llm handler
├── router.rs                 ← 注册 /llm Namespace（仅超管）
└── middleware/auth.rs        ← SUPER_ADMIN_PATHS 增 "/llm"
```

---

## 核心定义（各 handler 签名，函数体占位）

```rust
// ── handler/business/llm.rs ──
pub struct LlmNamespace;                    // 实现 Namespace trait，挂载以下端点

/// POST /llm/providers：创建 provider（gateway 公钥加密 api-key 落库）
pub async fn create_provider(state, auth, req: CreateProviderRequest) -> Result<Res<ProviderMeta>, ApiError> {
    // 校验超管(中间件已挡) → rsa_encrypt_public(req.api_key, &pub_pem) → insert
}
/// GET/PUT/DELETE /llm/providers/{id}
pub async fn get_provider / update_provider / delete_provider ...
/// POST /llm/models：创建模型（关联 provider_id）
pub async fn create_model(state, auth, req: CreateModelRequest) -> Result<Res<ModelMeta>, ApiError>
/// GET /llm/models、GET/PUT/DELETE /llm/models/{id}
pub async fn list_models / get_model / update_model / delete_model ...
/// POST /llm/models/{id}/default：置为全局默认（事务先清后置）
pub async fn set_default_model(state, auth, id: i64) -> Result<Res<ModelMeta>, ApiError> {
    // db 事务内：UPDATE llm_models SET is_default=false（全量）→ 当前 id SET is_default=true
}
```

`LlmNamespace::initialize` 用 `Endpoint` 宏给上述 handler 加 `utoipa` 文档，登记到 router 的 `namespaces` 列表。

---

## 调用关系

```
超管请求 ──▶ JWT/role_auth（/llm 前缀仅 SuperAdmin，SUPER_ADMIN_PATHS）──▶ LlmNamespace handler
                          │ create/update provider：读取 cfg.llm.public_key_pem → 公钥加密
                          ▼
                llm_providers / llm_models 表（密文 api-key）
```

---

## 设计要点

1. **`/llm` 前缀挂入 SUPER_ADMIN_PATHS**：创建/更新/删除等全部详细读写仅 `SuperAdmin`（ADR-033 决策 3）；中间件集中管控，handler 内部不写 `role ==` 硬编码（沿用 `role_auth` 机制）。
2. **gateway 只加密不持私钥**：create/update 用 `rsa_encrypt_public`（步骤 1）+ `cfg.llm.public_key_pem`（步骤 6）；gateway 进程不加载私钥，故无法解密（ADR-033 决策 2「能写不能读」硬隔离）；**密文不回显**在响应 `ProviderMeta` 中。
3. **set-default 事务先清后置**：同一事务内 `is_default 全置 false → 目标置 true`，保证唯一默认（ADR-033 决策 6）；并发事务由 DB 行锁/唯一性兜底，失败整体回滚。
4. **删除顺序约束**：删除 provider 前先删/迁移其 models（`llm_models.provider_id` 外键）；handler 处理软删顺序并返回可读错误。
5. **便利性**：provider 的 `provider` 字段名适配 `provider_to_adapter`；超管写接口不含登录用户所需的三字段列表（归步骤 8）。

**验收**：curl 以超管 token 可 CRUD provider/model、set-default；非超管访问 `/llm/*` 返回 403；DB 中 api_key 为密文字段且非明文；openapi.yaml 含新端点。