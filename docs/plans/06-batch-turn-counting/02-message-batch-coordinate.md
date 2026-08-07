# 步骤 2：消息坐标（Message.batch + 窗口裁剪复合坐标）

> 文件：`src/shared/schema/chat.rs`、`src/agent/context/builder.rs`
> 依赖：无

---

## 目标

消息类型携带 batch 坐标：`Message` 增加 `batch: Option<i32>` 字段（与 `turn` 并列），`MessageRecord` DTO 同步；滑动窗口裁剪（`trim_to_window`）从「distinct turn」改为「distinct (batch, turn)」复合坐标，保证跨 batch 后窗口语义正确。

---

## 模块结构

```
src/shared/schema/chat.rs     ← [改] Message / MessageRecord + batch
src/agent/context/builder.rs  ← [改] trim_to_window 复合坐标
```

---

## 核心定义

```rust
/// 对话消息——master loop 上下文的基本单元（agent 核心版本）
#[derive(Debug, Clone)]
pub struct Message {
    pub role: MessageRole,
    pub content: Vec<ContentBlock>,
    /// 所属批次（从 1 起；None = 未关联批次，如 system 消息 / 旧数据）
    pub batch: Option<i32>,
    /// 所属轮次（batch 内相对，从 0 递增的 loop 序号；None = 未关联轮次）
    pub turn: Option<i32>,
}

impl Message {
    /// 设置所属批次（builder 风格，与 with_turn 配套）
    pub fn with_batch(mut self, batch: i32) -> Self { ... }

    /// 批量设置坐标（builder 风格，batch + turn 一次设置）
    pub fn with_coord(mut self, batch: i32, turn: i32) -> Self { ... }
}

/// 消息记录（平台版本——在 agent 核心版本上叠加 DB 字段）
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct MessageRecord {
    /* 既有字段不变 */
    pub turn: Option<i32>,
    /// 所属批次（从 1 起；None = 未关联批次）
    pub batch: Option<i32>,   // [新]
}

impl From<message::Model> for MessageRecord { ... }   // 同步转换 batch
```

```rust
/// 滑动窗口裁剪（纯函数）——保留 system + 最近 max_turns 个 distinct (batch, turn) 的全部消息
///
/// 裁剪规则（从尾到头扫描，复合坐标 (batch, turn) 作为 distinct 键）：
/// - `turn = Some(t)` 的消息：按 (batch, turn) 收集 distinct 坐标，收集满 max_turns 后遇到新坐标停止
/// - `turn = None` 的消息：无条件保留（system 消息 / 本轮新注入的 user 输入）
/// - 首条 system 消息始终保留
///
/// `max_turns == 0` 表示不裁剪。
pub(crate) fn trim_to_window(msgs: &mut Vec<Message>, max_turns: usize) { ... }
// 实现要点：HashSet<(Option<i32>, i32)> 替代 HashSet<i32>；Some 分支取 (msg.batch, msg.turn)
```

---

## 调用关系

```
LoopEngine.run_inner ──▶ Message::with_coord(batch, turn) ──▶ session.append / persist_step
ContextBuilder.apply ──▶ trim_to_window(msgs, max_turns)     ← 复合坐标 distinct
gateway handler ──▶ MessageRecord::from(Model)               ← 转换 batch
```

---

## 设计要点

1. **batch 与 turn 都是 Option**：`turn = None` 的语义是「未关联轮次」（system 消息、首轮注入的用户输入），batch 沿用同一惯例；旧数据 `batch = NULL` 与 system 消息共用 None，在窗口裁剪中不参与 distinct 计数，天然兼容。
2. **复合坐标 distinct 是正确性关键**：turn 归零后不同 batch 的 turn 会重复（batch1 turn0..5、batch2 turn0..3）。若窗口仍按单 turn 去重，跨 batch 时旧 batch 消息会被错误保留/丢弃，上下文错乱。`(batch, turn)` 二元组在会话内唯一，替代现有 `HashSet<i32>` 即恢复原有裁剪语义。
3. **`with_coord` 一次设置两字段**：LoopEngine 内所有 `with_turn(turn)` 调用点统一替换为 `with_coord(batch, turn)`，避免「设置 turn 忘设 batch」的遗漏面（步骤 4 执行替换）。
4. **MessageRecord 加字段属 API 契约变更**：`batch: Option<i32>` 对外序列化新增可选字段；`serde` 对未知字段默认忽略，老前端兼容；api-contract 同步见步骤 8。
5. **`Conversation.total_turns` 语义不变**（会话级累计），仅在注释中明确；无需改 DTO 字段。
6. **窗口配置注释同步**：`SessionConfig.max_context_window` 注释（"热区保留的最大 turn 数"）在坐标变更后改为「最大轮次坐标数（distinct (batch, turn)）」，避免语义误导。
