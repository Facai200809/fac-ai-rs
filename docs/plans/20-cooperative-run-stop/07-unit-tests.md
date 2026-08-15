# 步骤 7：单元测试

> 文件：`src/test/unit/cancel.rs`（新增）、`src/test/unit/loop_engine.rs`（扩展）、`src/test/unit/provider.rs`（扩展）、`src/test/unit/chat_handler.rs`（扩展）、`src/test/unit/mod.rs`（登记 cancel.rs）
> 依赖：[步骤 2](./02-gateway-chat-admission.md)、[步骤 3](./03-gateway-chat-stop-endpoint.md)、[步骤 5](./05-loop-engine-stop.md)、[步骤 6](./06-provider-chunk-cancel.md)

---

## 目标

按 test-rule.md（归口 `src/test/unit/`、按功能点拆文件、中文测试名、mod.rs 只登记）补齐停止能力的确定性路径单测：令牌语义、三级安全点收口、chunk 部分输出组装、gateway 纯逻辑。运行时边界用例（checkpoint 收口 / 安全点）**必须**归入 `src/test/unit/` 对应文件（test-rule §3）。

---

## 模块结构

```
src/test/unit/
├── mod.rs            ← 登记：pub mod cancel;
├── cancel.rs         ← 新增：RunCancel 令牌语义 / WatchGuard 生命周期（纯内存，不连 Redis）
├── loop_engine.rs    ← 扩展：Stopped 收口路径
├── provider.rs       ← 扩展：chunk 级取消部分输出组装
└── chat_handler.rs   ← 扩展：ChatStop DTO 序列化 / 状态分支纯逻辑
```

---

## 核心定义（测试点清单——函数名即断言，编码阶段补 `{ ... }` 体）

```rust
// src/test/unit/cancel.rs
//! RunCancel 令牌语义与 watcher 生命周期（不连 Redis：令牌部分可纯内存验证）。

// RunCancel 构造：令牌初始未置位
#[test]
fn 令牌_初始未置位() { ... }   // is_requested() == false

// 令牌可置位（模拟 watcher 置位路径）
#[test]
fn 令牌_置位后请求停止() { ... }   // token.store(true) 后 is_requested() == true

// WatchGuard Drop 中止 watcher（用假 pool 构造 RunCancel，spawn_watcher 后立即 drop，
// 断言 JoinHandle 已终止——不依赖真实 Redis）
#[test]
fn watcher_守卫drop中止任务() { ... }

// cancel_key 构造
#[test]
fn 取消标志key_格式() { ... }   // cancel_key(42) == "agent:cancel:42"
```

```rust
// src/test/unit/loop_engine.rs（扩展——新增 Stopped 路径用例）
//! 既有 MockProvider 复用（chat_stream_cancellable 默认实现 = chat_stream）；
//! 新增「令牌预置型」Mock：构造时持 Arc<AtomicBool>，chat_stream 返回 EndTurn 响应，
//! 测试在调用前置位令牌模拟「停止已到达」。

// 轮头安全点：令牌预置 → 首轮 REASON 前收口
#[test]
fn 轮头安全点_令牌置位返回stopped() {
    // 断言：LoopOutcome::Stopped { partial: None }
    // 断言：store 快照 status == "stopped"（持久化 Mock store 或经 checkpoint 追踪）
    // 断言：首轮用户输入已随 stopped checkpoint 落盘（设计要点 6：用户消息不能丢）
    //       —— 消息表含 1 条 user 消息（内容 == 本次输入），非空 delta 落盘
}

// 推理后安全点：Mock 的 chat_stream_cancellable 返回部分响应（模拟 chunk break）
// + 令牌在调用后置位 → 同轮收口，部分文本落盘
#[test]
fn 推理后安全点_部分文本按消息格式落盘() {
    // Mock 覆盖 chat_stream_cancellable：cancel 为 Some 且已置位 → 返回
    //   ProviderResponse { stop_reason: Other("cancelled"), text: Some("部分回答"), tool_calls: vec![], ... }
    // 测试将令牌预置 → run() 返回 Stopped { partial: Some("部分回答") }
    // 断言：消息表含 1 条 assistant 消息（内容含 ContentBlock::Text == "部分回答"），
    //       **content 非空**（禁止经 to_message() 组装——其会产出空 content，见步骤 5 设计要点 6）
    // 断言：快照 status == "stopped"
}

// 推理后安全点：break 时无任何内容 → 不产生空消息（MUST）
#[test]
fn 推理后安全点_无内容不落空消息() {
    // Mock 返回空文本 + 空工具调用 → delta 为空 → 消息表 0 条新增，status 仍为 stopped
}

// 收口事件：Stopped → RUN_FINISHED { outcome: Success, stopReason: "stopped" }
#[test]
fn 停止收口_终态事件为run_finished_stopped() {
    // 用捕获型 sink（复用既有 RecordingSink 模式）收集事件：
    // 断言 StreamStart 后出现 StreamEnd { stop_reason: "stopped" }
    // （sink 翻译为 RUN_FINISHED 的 wire 断言归 agui_sink 测试，见下）
}

// 空响应防御优先级：取消优先于 Completed（推理后令牌置位时不走空响应 Completed 路径）
#[test]
fn 推理后安全点_优先于空响应防御() { ... }
```

```rust
// src/test/unit/agui_sink.rs（扩展或复用既有——StreamEnd 翻译表已覆盖 stop_reason 透传）
//! 断言 RUN_FINISHED 的 wire 载荷：outcome 恒为 success（官方枚举不变），
//! stopReason == "stopped"（passthrough 扩展字段）。

#[test]
fn stream_end_stopped_翻译为run_finished_stop_reason() {
    // RunState::on_event(StreamEnd{stop_reason:"stopped"}) →
    //   AguiEvent::RunFinished { outcome: AguiOutcome::Success, stop_reason: Some("stopped") }
}
```

```rust
// src/test/unit/provider.rs（扩展——chunk 级取消部分输出组装）
//! GenaiProvider 的 break 路径测试：令牌中途置位 → 提前返回部分响应。
//! 需要可注入的流式源：将 do_chat_stream_cancellable 的流式消费循环抽为
//! 「消费 async iterator + cancel 令牌」的内部函数（纯逻辑可测），或用
//! genai 测试桩（既有 provider 测试如无可复用桩则抽函数）。

// chunk 中途置位 → break 并返回部分文本
#[test]
fn chunk级取消_部分文本组装() {
    // 流依次产生：TextStart / 2×TextChunk / 置位令牌 / 更多 chunk（应被跳过）
    // 断言：返回 ProviderResponse { text: Some(前2chunk拼接), tool_calls: vec![], stop_reason: Other("cancelled") }
    // 断言：补发了 TextEnd { whole: 前2chunk拼接 }
}

// chunk 置位时正在流工具参数 → 部分工具调用丢弃
#[test]
fn chunk级取消_部分工具调用丢弃() {
    // 流：ToolStart / ToolArgs×2 / 置位 → break
    // 断言：response.tool_calls 为空；不补发 ToolEnd
}

// cancel = None → 走完整路径（默认退化等价）
#[test]
fn chunk级取消_无令牌走完整路径() {
    // cancel = None → 行为与 do_chat_stream 一致（完整聚合 + 成本计算）
}
```

```rust
// src/test/unit/chat_handler.rs（扩展——纯逻辑部分；DB 相关归集成测试）
//! ChatStop DTO 序列化 / thread_id 解析（不连 DB）。

#[test]
fn 停止输入_threadId解析为会话id() { ... }  // "42" → 42（对齐 /chat 解析）

#[test]
fn 停止输入_非数字threadId报校验错误() { ... }

#[test]
fn 停止响应_三分支序列化() { ... }
// { status: "accepted", message: ... } → JSON snake_case 字段断言
```

---

## 调用关系

```
cargo test --lib
   ├─► unit::cancel        （令牌 / watcher 生命周期，纯内存）
   ├─► unit::loop_engine   （三级安全点 / 收口落盘 / 事件，Mock Provider + 令牌预置）
   ├─► unit::agui_sink     （RUN_FINISHED stopReason 翻译，纯函数）
   ├─► unit::provider      （chunk break 部分输出，流桩 + 令牌中途置位）
   └─► unit::chat_handler  （DTO / threadId 解析，纯逻辑）
```

---

## 设计要点

1. **Redis 依赖从单元测试中隔离**：令牌置位/检查、watch 生命周期、key 构造均可纯内存验证（不连 Redis）；`consume_entry` / `cancel_flag_exists` / `set_cancel_flag` 的 Redis 交互归步骤 8 集成冒烟（活体 Redis，`#[ignore]`）。`RunCancel` 构造持有 `deadpool_redis::Pool`——单测可用 `create_pool` 指向本地 Redis 或（更优）将令牌/watcher 逻辑与池解耦为可注入结构，保证 `cargo test --lib` 无外部依赖全绿。
2. **测试三明治分层**：单测（本步骤）验证「令牌置位 → 收口路径」的确定性逻辑与事件翻译；集成（步骤 8）验证「Redis 标志 → 令牌置位」的链路与端点语义——两层各自闭合，避免单测依赖活体 Redis（test-rule：集成/冒烟才允许外部依赖）。
3. **Mock Provider 复用既有模式**：`chat_stream_cancellable` 默认方法 = `chat_stream`，既有 `MockProvider` 零改动即可跑通大部分用例；新增「令牌感知」Mock 仅覆盖 cancellable 方法模拟 chunk break 的部分响应（`Other("cancelled")` + 部分文本），验证 run_inner 推理后安全点的收口。
4. **空消息 MUST 有专项断言**：ADR-025 负面后果第 3 条要求「部分输出落盘不产生空消息、不破坏 content 结构」专项测试——`推理后安全点_无内容不落空消息` 与 `chunk级取消_部分工具调用丢弃` 两条用例直接对应该 MUST，防止回归。
5. **收口不变式断言对齐 coding-rule §10.1**：`停止收口_...` 用例断言消息落盘**只**经 checkpoint 路径（消息表条数与 status 原子一致），隐含验证「唯一写入口」未被安全点绕过（散落 save_msg 直调在自检 grep 中也会暴露）。
