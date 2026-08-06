# 步骤 5：配置接入——AgentConfig 三字段（三处同步）

> 文件：`src/shared/config/loader.rs`（改）、`src/shared/config/config.example.toml`（改）
> 依赖：无

---

## 目标

按 coding-rule §6 的三处同步要求（结构体 / 示例配置 / 校验），为 `AgentConfig` 新增三个
上下文管理字段（ADR-002 决策 6：配置统一接入 AgentConfig），供步骤 6 组装 `ContextConfig` 使用。

---

## 模块结构

```
src/shared/config/loader.rs            ← [改] AgentConfig +3 字段
src/shared/config/config.example.toml  ← [改] [agent] 段 +3 项
config.toml                            ← [改] 若仓库存在本地配置文件，同步 +3 项（gitignore 内则跳过）
```

---

## 核心定义

### 5.1 AgentConfig 新增字段（loader.rs）

```rust
// src/shared/config/loader.rs

pub struct AgentConfig {
    // ... 既有字段 ...

    /// 滑动窗口大小（热区保留的最大 turn 数），默认 20
    #[serde(rename = "max-context-window")]
    pub max_context_window: usize,

    /// 温记忆最大注入条数，默认 10
    #[serde(rename = "max-warm-records")]
    pub max_warm_records: usize,

    /// 单次工具输出最大字节数，超出截断 + 落盘，默认 51200（50KB）
    #[serde(rename = "tool-output-max-bytes")]
    pub tool_output_max_bytes: usize,
}
```

> `AppConfig::validate()` 的通用非零校验自动覆盖三个新字段（数值 0 报"必须大于 0"），
> 无需新增专门校验分支；`EXEMPT_FIELDS` 不加这三个字段。

### 5.2 示例配置（config.example.toml）

```toml
[agent]
mcp-enable = true
skill-enable = true
a2a-enable = true

# 运行时配置
workspace = "./workspace"
deno-path = "deno"
max-turns = 50
max-cost-usd = 5.0
tool-timeout-secs = 30

# ── 上下文管理（步骤 5 新增）──
# 滑动窗口大小——热区最多保留几个 turn（一次 user→assistant 往返），默认 20
max-context-window = 20
# 温记忆最大注入条数，默认 10
max-warm-records = 10
# 单次工具输出最大字节数，超出截断 + 落盘，默认 51200（50KB）
tool-output-max-bytes = 51200

[agent.llm]
...
```

### 5.3 配置 → ContextConfig 组装（步骤 6 使用，此处定义映射约定）

```rust
// agent/mod.rs（步骤 6 接线处）

let ctx_cfg = context::ContextConfig {
    base_prompt: MASTER_SYSTEM_PROMPT.to_string(),   // 步骤 6 精简后的角色定义
    max_context_window: cfg.agent.max_context_window,
    max_warm_records: cfg.agent.max_warm_records,
    tool_output_max_bytes: cfg.agent.tool_output_max_bytes,
};
```

---

## 调用关系

```
config.toml / config.example.toml
    │  (kebab-case)
    ▼
AppConfig::from_toml_str → cfg.validate()（通用非零校验，0 值直接报错退出）
    │
    ▼
agent::run_loop(cfg, ...) / build_persistent_engine(cfg, ...)
    │
    ├─ SessionConfig { max_context_window: cfg.agent.max_context_window, ... }   ← 窗口参数进 Session
    └─ ContextConfig { base_prompt, max_context_window, max_warm_records, tool_output_max_bytes }
          └─ → LoopEngine::new(..., ctx_cfg)                                     ← 步骤 6
```

---

## 设计要点

1. **三处同步不可偏废**（coding-rule §6）：`loader.rs` 结构体、`config.example.toml`、
   `validate()` 校验缺一不可。`config.toml` 若存在本地文件（通常被 gitignore）需手动同步，
   否则 serde 解析会因缺字段直接报错。

2. **为何三字段放 `[agent]` 段而非独立 `[agent.context]` 子段**：v1 设计用过
   `[agent.context]` 子段，但 plan 04 已落地的 `AgentConfig` 是扁平结构（max-turns 等都在
   `[agent]` 直接下），三个新字段与既有运行时参数同级即可，保持配置组织一致
   （ADR-002 决策 6："与既有 `[agent]` 配置段保持一致"）。

3. **校验复用通用机制**：`validate()` 的递归非空/非零校验自动覆盖新字段（数值 0 报错），
   无需改 `collect_errors`；这同时保证"配置了 0 值"（语义为非法）在启动即暴露，
   避免运行期静默使用默认值。

4. **默认值与 `ContextConfig::default()` 对齐**：20 / 10 / 51200 三处保持一致
   （example.toml 注释值 = ContextConfig::default = 文档约定），防止"配置缺省 ≠ 代码缺省"。

---

## 测试（`src/test/unit/config.rs`）

- 补用例：含三个新字段的 TOML 解析成功，kebab-case ↔ snake_case 映射正确
- 补用例：任一字段为 0 时 `collect_errors()` 返回对应错误（`agent.max-context-window 必须大于 0` 等）
- 既有配置用例全量保持通过
