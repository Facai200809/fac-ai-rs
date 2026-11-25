# 02 模型与配置

## `src/shared/models/kb.rs`

新增 `pub mod kb_entity / kb_entity_relation / kb_chunk_entities`，字段与迁移 01 一一对应（entity_base_with_tenant! 宏同款）；`kb` entity 增 `kg_enabled: bool`。

## `src/shared/config/loader.rs`（KbConfig 追加）

```rust
#[serde(rename = "kg-enable", default)] pub kg_enable: bool,
#[serde(rename = "kg-model", default)] pub kg_model: String,
#[serde(rename = "kg-base-url", default)] pub kg_base_url: String,
#[serde(rename = "kg-api-key", default)] pub kg_api_key: String,
#[serde(rename = "kg-max-gleaning", default = "default_kg_max_gleaning")] pub kg_max_gleaning: u32,
#[serde(rename = "kg-similarity-threshold", default = "default_kg_sim_threshold")] pub kg_similarity_threshold: f32,
```

`config.open.toml.example` 同步注释段。缺省全部关闭 → 现网零行为变化。
