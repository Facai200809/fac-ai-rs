# 步骤 1：WorkerConfig 扩展 poll_interval

> 文件：`src/shared/config/loader.rs`、`config.toml`、`config.example.toml`
> 依赖：无

---

## 目标

为 WorkerConfig 增加 `poll_interval` 字段（轮询间隔，秒），coding-rule §6 三处同步。

---

## 模块结构

```
src/shared/config/
├── loader.rs           ← WorkerConfig 结构体 + validate
├── config.toml         ← 实际配置
└── config.example.toml ← 示例配置
```

---

## 核心定义

### WorkerConfig 扩展

```rust
/// Worker 配置
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct WorkerConfig {
    #[serde(rename = "max-concurrency")]
    pub max_concurrency: usize,

    /// PG 队列轮询间隔（秒），默认 2
    #[serde(rename = "poll-interval", default = "default_poll_interval")]
    pub poll_interval: u64,
}

/// poll-interval 默认值（2 秒）
fn default_poll_interval() -> u64 {
    2
}
```

### config.toml / config.example.toml 同步

```toml
[worker]
max-concurrency = 100
poll-interval = 2
```

---

## 调用关系

```
cli/worker.rs → worker::run(cfg)
                   └→ cfg.worker.poll_interval  (主循环 sleep 时长)
                   └→ cfg.worker.max_concurrency (Semaphore 容量)
```

---

## 设计要点

1. **`default = "default_poll_interval"`**：使用 serde default 函数而非直接硬编码默认值，确保已有 config.toml 不含 `poll-interval` 时也能正常解析（向后兼容）。

2. **validate 自动覆盖**：现有 `collect_errors()` 对数值字段做 `> 0` 校验。`poll_interval = 2` 自然通过。如果用户配置 `poll-interval = 0`，会被 validate 拦截并报错 `"worker.poll-interval 必须大于 0"`。不需要额外豁免。

3. **不加 `stale-threshold` 配置**：stale 恢复阈值硬编码 30 分钟（步骤 3），避免过度配置化。后续如有需求再提为字段。
