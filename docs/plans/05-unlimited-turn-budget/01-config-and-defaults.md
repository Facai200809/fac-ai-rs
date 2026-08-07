# 步骤 1：配置与默认值变更（50 → 0）

> 文件：`src/shared/config/config.example.toml` / `src/cli/agent.rs` / `src/agent/session.rs` / `src/shared/config/loader.rs` / `README.md`
> 依赖：无

---

## 目标

将轮次上限的产品默认值从 50 改为 0（无限制），并同步文档注释与根 README 配置示例，让「默认不限制轮次」成为唯一入口一致的行为。

---

## 模块结构

```
src/
├── shared/config/config.example.toml  ← [改] max-turns = 50 → 0（含注释）
├── shared/config/loader.rs            ← [改] AgentConfig.max_turns 字段注释（默认最大轮次 → 0 = 无限制）
├── cli/agent.rs                       ← [改] --max-turns 默认 "50" → "0"
├── agent/session.rs                   ← [改] SessionConfig::default() max_turns: 50 → 0
└── README.md                          ← [改] 配置示例 max-turns = 50 → 0（含注释）
```

---

## 核心定义

```rust
// src/shared/config/config.example.toml
[agent]
# 最大轮次上限（0 = 无限制，ADR-005 默认无限制）
max-turns = 0

// src/cli/agent.rs（AgentSubCommand::Run）
/// 最大轮次（0 = 无限制，覆盖配置）
#[arg(long, default_value = "0")]
max_turns: usize,

// src/agent/session.rs（SessionConfig::default）
Self {
    // ...
    max_turns: 0,          // 轮次上限（0 = 无限制，默认无限制，ADR-005）
    // ...
}

// src/shared/config/loader.rs（AgentConfig 字段注释）
/// 最大轮次（0 = 无限制，默认无限制）
#[serde(rename = "max-turns")]
pub max_turns: usize,

// README.md（配置示例段，原 82 行）
max-turns = 0               # 单次循环最大轮次（0 = 无限制）
```

---

## 调用关系

```
config.example.toml ──(用户复制为 config.toml)──▶ AppConfig::from_file
        │                                                 │
README.md 配置示例 ──(用户按文档手写 config.toml)──────┘   ├──▶ cli --max-turns(默认0) ──▶ AgentCommand::Run.max_turns
                                                        └──▶ cfg.agent.max_turns ──▶ SessionConfig.max_turns
                                                                                          │
                                                                                          └──▶ Budget::new(max_turns, ...)
```

---

## 设计要点

1. **四处默认值/示例必须同步改**（`coding-rule.md` §6 精神）：配置文件示例、CLI 参数、SessionConfig::default() 是三个独立入口；根 README 的配置示例是用户手写 config.toml 的参考入口（ADR-005 缓解措施「文档明确 0 = 无限制 语义」），四者漏改一处都会导致「文档说 50、实际无限制」或反之的不一致。
2. **loader.rs 结构体与 validate() 无需变更**：`AgentConfig.max_turns` 字段与序列化映射保持原样（字段保留是 ADR-005 决策），0 语义已存在；仅更新字段文档注释（coding-rule §7 注释与语义一致）。
3. **`Budget::default()`（derive）天然为 0**，`is_within()` 已实现 `max_turns == 0 || turns < max_turns`，运行时终止逻辑零改动——本步骤只改「喂进去的默认值」。
4. **`context/builder.rs` 不联动**：窗口裁剪参数是 `max_context_window`（默认 20），与 `max_turns` 无耦合；`trim_to_window` 注释中「0 = 不裁剪」约定依然成立，不改。
5. **resume 路径自动生效**：`resume_loop` 使用 `cfg.agent.max_turns`（mod.rs:208），配置默认改 0 后恢复运行同样无轮次限制，无需额外改动。
