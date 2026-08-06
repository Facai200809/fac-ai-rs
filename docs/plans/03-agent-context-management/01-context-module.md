# 步骤 1：context 子模块骨架 + MemoryInjector 格式化器

> 文件：`src/agent/context/mod.rs`（新）、`src/agent/context/memory_injector.rs`（新）
> 依赖：无

---

## 目标

创建 `src/agent/context/` 子模块（在 `agent/mod.rs` 登记），定义上下文管理统一配置
`ContextConfig`，并落地第一个组件：`MemoryInjector`（冷/温记忆**格式化器**，纯函数、无 DB）。

> ADR-002 决策 1：MemoryInjector 只负责格式化查询结果，查询逻辑下沉 store（步骤 4 实现 `load_memories`）。

---

## 模块结构

```
src/agent/
├── mod.rs                        ← [改] +pub mod context;
└── context/                      ← [新]
    ├── mod.rs                    ← pub mod builder|memory_injector|truncator; ContextConfig
    └── memory_injector.rs        ← MemoryInjector + MemoryInjection
```

---

## 核心定义

### 1.1 ContextConfig（上下文管理统一配置，context/mod.rs）

```rust
// src/agent/context/mod.rs

/// 上下文管理统一配置（步骤 5 从 AgentConfig 组装，步骤 6 注入 LoopEngine）
#[derive(Debug, Clone)]
pub struct ContextConfig {
    /// System prompt 模板（角色定义部分，不包含工具清单——清单由 ContextBuilder 动态生成）
    pub base_prompt: String,
    /// 滑动窗口大小（热区保留的最大 turn 数），默认 20
    pub max_context_window: usize,
    /// 温记忆最大注入条数，默认 10
    pub max_warm_records: usize,
    /// 单次工具输出最大字节数，超出截断 + 落盘，默认 51200（50KB）
    pub tool_output_max_bytes: usize,
}

impl Default for ContextConfig {
    fn default() -> Self {
        Self {
            base_prompt: "你是一个通用任务助手。".into(),
            max_context_window: 20,
            max_warm_records: 10,
            tool_output_max_bytes: 51200,
        }
    }
}
```

### 1.2 MemoryInjector（纯格式化器，memory_injector.rs）

```rust
// src/agent/context/memory_injector.rs

use crate::shared::schema::memory::MemoryRecord;

/// 格式化后的记忆注入结果（ContextBuilder 按 Option 决定是否拼接段落）
#[derive(Debug, Clone, Default)]
pub struct MemoryInjection {
    /// 冷记忆段落（None = 无冷记忆，不拼接）
    pub cold_section: Option<String>,
    /// 温记忆段落（None = 无温记忆，不拼接）
    pub warm_section: Option<String>,
}

/// 记忆注入器——只负责把记忆记录格式化为 system_prompt 片段（无 DB、无 async）
///
/// 查询逻辑下沉 store（`ConversationContext::load_memories`，步骤 4）；
/// 本组件是纯函数，输入 `&[MemoryRecord]`，输出格式化段落，便于单元测试。
pub struct MemoryInjector {
    /// 温记忆最大注入条数（超出丢弃，默认 10）
    max_warm_records: usize,
}

impl MemoryInjector {
    /// 创建格式化器
    pub fn new(max_warm_records: usize) -> Self { ... }

    /// 格式化冷/温记忆记录为 prompt 段落
    ///
    /// - `cold` 记录：按传入顺序（store 已按 confidence 降序）格式化
    /// - `warm` 记录：截断到 max_warm_records 条后格式化
    /// - 空记录 → 对应字段为 None
    pub fn format(&self, cold: &[MemoryRecord], warm: &[MemoryRecord]) -> MemoryInjection {
        // let cold_section = _format_cold_section(cold);
        // let warm_section = _format_warm_section(&warm[..min(warm.len(), self.max_warm_records)]);
        // MemoryInjection { cold_section, warm_section }
        ...
    }

    /// 格式化冷记忆为 "## 长期记忆（用户画像）" 段落
    fn format_cold_section(records: &[MemoryRecord]) -> Option<String> {
        // 空 → None
        // 否则 → "## 长期记忆（用户画像）\n\n以下是你已知的关于当前用户的长期偏好和背景信息:\n\n- {key}: {value}\n..."
        ...
    }

    /// 格式化温记忆为 "## 近期记忆" 段落
    fn format_warm_section(records: &[MemoryRecord]) -> Option<String> {
        // 空 → None
        // 否则 → "## 近期记忆\n\n以下是从近期会话中提取的关键信息:\n\n- {key}: {value}\n..."
        ...
    }
}
```

---

## 调用关系

```
LoopEngine（步骤 6 注入）
│
├─ store.load_memories(tenant_id, user_id, "user", max_warm_records)   ← 步骤 4：查询下沉 store
│     └─ → MemoryBundle { cold: Vec<MemoryRecord>, warm: Vec<MemoryRecord> }
│
├─ memory_injector.format(&bundle.cold, &bundle.warm)                  ← 本步骤：纯格式化
│     └─ → MemoryInjection { cold_section, warm_section }
│
└─ context_builder.apply(session, &mut req, &injection)                ← 步骤 2：拼接进 system_prompt
```

数据流向：`DB(cold/warm 表) → store 查询 → Vec<MemoryRecord> → MemoryInjector → MemoryInjection → ContextBuilder`

---

## 设计要点

1. **MemoryInjector 为何是无 DB 纯函数**：ADR-002 决策 1 明确"只负责格式化查询结果，查询逻辑复用 store 层"。
   记忆查询（多条件过滤 + 排序 + limit）下沉 store 后，MemoryInjector 无 async、无 sea-orm 依赖，
   单测无需 DB mock，同时保持"store 是 agent 层唯一持久化通道"的架构一致性。

2. **warm 截断在格式化侧而非查询侧**：store 查询可返回全部未过期温记忆（数量通常可控），
   截断到 `max_warm_records` 是展示策略（与存储解耦）；若未来温记忆膨胀，可再下沉 SQL LIMIT，
   本步骤不动接口。

3. **格式化段落格式固定**：冷记忆标题 `## 长期记忆（用户画像）`、温记忆标题 `## 近期记忆`，
   条目格式 `- {key}: {value}`。格式是 ContextBuilder 的输入契约，变更需同步两侧测试。

4. **`MemoryInjection` 字段用 `Option<String>`**：None 表示无记忆，ContextBuilder 不拼接对应段落；
   这与 v1 设计一致，纯内存模式（store=None）下直接传空 `MemoryInjection::default()`。

5. **ContextConfig 聚合四参数而非散传**：LoopEngine::new 已有 5 个参数，再加 4 个散参数膨胀到 9 个；
   上下文四参数语义聚合（prompt 模板 + 窗口 + 记忆 + 截断），作为一个结构体传入，
   后续新增上下文参数（如未来 LLM 压缩的阈值）只改 ContextConfig。

---

## 测试（归口 `src/test/unit/context.rs`，需在 `src/test/unit/mod.rs` 登记 `pub mod context;`）

- `MemoryInjector::format`：冷/温记录 → 正确段落文本；空记录 → None
- 温记忆超过 `max_warm_records` 时截断条数
- `ContextConfig::default()` 默认值（20 / 10 / 51200）
