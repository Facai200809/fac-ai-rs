# 步骤 2：provider 构造支持模型覆盖

> 文件：`src/agent/provider/mod.rs`、`src/agent/provider/core.rs`
> 依赖：无（可并行于步骤 1）

---

## 目标

为 provider 构造注入模型覆盖：在既有 `build_provider(&LlmConfig)` 之上新增 `build_provider_with_model(cfg, Option<&str>)`，以支持「按会话/按 agent 决定 model」而不改配置对象本身。

---

## 模块结构

```
src/agent/provider/
├── mod.rs   ← 新增 build_provider_with_model（薄封装）
└── core.rs  ← 不动；复用 existing build_provider 内部逻辑
```

---

## 核心定义

```rust
// agent/provider/mod.rs
/// 构造 provider，可选择用 `model_override` 覆盖配置里的默认 model。
///
/// - `Some(model)` 且非空 → 以该 model 构建；`None` 或空串 → 用 `cfg.model`。
/// - 不修改调用方传入的 `cfg`（内部 clone）。
pub fn build_provider_with_model(
    cfg: &LlmConfig,
    model_override: Option<&str>,
) -> anyhow::Result<Box<dyn LlmProvider>> {
    let mut cfg = cfg.clone();
    if let Some(m) = model_override.filter(|s| !s.is_empty()) {
        cfg.model = m.to_owned();
    }
    build_provider(&cfg)
}

/// 既有：保持不变
pub fn build_provider(cfg: &LlmConfig) -> anyhow::Result<Box<dyn LlmProvider>> { ... }
```

---

## 调用关系

```
resolve_runtime_cfg / build_persistent_engine / new_persistent
        │  model_override: Option<&str>
        ▼
build_provider_with_model(cfg, override)
        └─→ clone cfg → (覆盖 model) → build_provider(cfg)
```

---

## 设计要点

1. **薄封装复用**：不在 `core.rs` 另造 client 构造逻辑；`build_provider` 的 `from_config` 已承载 endpoint+auth+adapter+model 注入（[core.rs](../../../src/agent/provider/core.rs#L58-L60)），覆盖 model 后走原路即可。
2. **不改配置对象**：`cfg.agent.llm` 是全局共享引用，覆盖 model 若原地改会污染并发会话；`clone + 局部替换` 保证隔离。
3. **空串兜底**：`model_override` 为 `None` 或空串时退回复用 `cfg.model`，避免误吞参数后构造失败。但注意：ADR-032 要求「绑定 agent 且 model 为空 → 装配期报错」，该强约束由步骤 3 的 resolver 承担，本步骤只做「非空才覆盖」的机械替换，不隐式决定业务失败策略。
4. `LlmConfig` 已 derive `Clone`（[loader.rs](../../../src/shared/config/loader.rs#L162)），clone 无成本问题。