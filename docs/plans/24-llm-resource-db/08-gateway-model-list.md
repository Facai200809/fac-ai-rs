# 步骤 8：登录用户可见的精简模型列表（gateway /models）

> 文件：`src/gateway/handler/business/llm.rs`（追加）、`src/gateway/router.rs`
> 依赖：[步骤 3](./03-entities-data-layer.md)、[步骤 4](./04-migration.md)

---

## 目标

暴露一个**登录用户可见**的精简模型列表端点 `GET /models`，仅返回 `model_id / model_name / provider_name` 三字段（ADR-033 决策 4），供前端模型选择控件使用；不走 `/llm` 超管前缀，避免最小暴露被超管白名单误挡。

---

## 模块结构

```
src/gateway/
├── handler/business/llm.rs   ← 追加 list_model_options handler（返回 Vec<ModelOption>）
└── router.rs                 ← /models 独立路由登记 + openapi stub
```

---

## 核心定义

```rust
/// GET /models：登录用户可见的精简模型列表（三字段）
pub async fn list_model_options(state) -> Result<Vec<ModelOption>, ApiError> {
    // 联表 llm_models ⋈ llm_providers（非软删）
    // 每行映射为 schema::llm::ModelOption { model_id, model_name, provider_name }
    // 仅暴露三字段，不含 provider_id / is_default / 密钥
}
```

---

## 调用关系

```
登录用户 ──▶ GET /models（默认放行，非超管前缀）──▶ list_model_options ──▶ Vec<ModelOption>
                                                      │ 联表 llm_models ⋈ llm_providers
                                                      ▼
                                      仅三字段 DTO 返回（最小暴露）
```

---

## 设计要点

1. **独立路由 + 独立 DTO**：`/models` 若不挂 Namespace 则加 `#[utoipa::path]` 文档 stub 并在 router.rs 登记（对齐既有 `/agent/{id}/skills` 独立路由模式）；返回类型用独立 `ModelOption`，避免复用 `ModelMeta` 误泄露 provider_id 等内部字段（最小暴露）。
2. **不走超管前缀**：`/models` 不含 `/llm` 前缀，避免被 role_auth 超管白名单拦成 403；登录用户（含普通用户）均可访问，符合「做模型选择控件」的产品需要。
3. **三字段对齐 DTO**：`provider_name` join 自 `llm_providers.name`；绝不透出 `api_key` 相关任何字段。
4. **联表查询复用**：少量联表在 handler 内用 db 泛型完成，不新增专用 Entity reader（避免碎片）；若后续频繁则下沉 `db`。

**验收**：普通用户 token 访问 `GET /models` 返回三字段列表；响应不含密钥/provider_id；openapi.yaml 含该端点。