# 步骤 5：命中测试 API

> 文件：`src/shared/schema/kb.rs`、`src/gateway/handler/business/kb.rs`
> 依赖：步骤 3（4 可选增强返回）

## 目标

管理面命中测试端点：`POST /kb/{id}/hit-test`，返回带通道明细的检索结果。

## 核心定义

```rust
// src/shared/schema/kb.rs
pub struct KbHitTestRequest { pub query: String, pub top_k: Option<usize> }
pub struct KbHitTestHit {
    pub document_id: i64, pub chunk_id: i64, pub seq: i32,
    pub document_title: String, pub heading_path: Vec<String>, pub content: String,
    pub vector_score: Option<f64>, pub keyword_score: Option<f64>,
    pub fused_score: Option<f64>, pub rerank_score: Option<f64>, pub score: f64,
}
pub struct KbHitTestResponse { pub kb_id: i64, pub hits: Vec<KbHitTestHit> }
```

handler：`load_kb`（tenant 归属，ADR-059 同口径，跨租户 404）→ 直接以该 kb 调用混合检索（复用 service 内部函数，不要求 agent 绑定）→ DTO。路由注册进 `group()`，utoipa schema 登记。

## 调用关系

```
POST /kb/{id}/hit-test → auth(tenant) → load_kb → KbService::hybrid_search_kb（单 kb，含 rerank）→ KbHitTestResponse
```

## 设计要点

1. 管理面不做 agent 白名单：hit-test 属知识库管理（调参/演示），不向 agent 上下文注入内容；`kb_search` 工具路径与门禁完全不变。
2. 通道分数全量返回，供前端命中测试与 kbval 评测对账。
