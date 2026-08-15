# 步骤 06：测试（单元 + 集成）

> 文件：`src/test/unit/agui_schema.rs`、`src/test/unit/chat_handler.rs`、`src/test/unit/sse_bridge.rs`、`src/test/integration/chat_sse_smoke.rs`
> 依赖：[步骤 01](./01-basic-types.md) 至 [步骤 05](./05-router-openapi.md)（被测代码已就绪）

---

## 目标

为「发送与订阅拆分」补测试：就绪事件 wire 形态、受理响应 DTO 序列化（雪花 ID string）用单元测试锁定；既有 `is_terminal` 与 `extract_input_text` / `build_extra` 测试保留验证回归；集成冒烟说明更新。测试全部归口 `src/test/`（test-rule 红线，不散落业务源码）。

---

## 模块结构

```
src/test/unit/
├── agui_schema.rs   ← 新增 subscription_ready_raw 序列化断言（wire 形态锁定）
├── chat_handler.rs  ← 新增 ChatAcceptResponse 序列化断言（既有 helper 测试保留）
└── sse_bridge.rs    ← is_terminal 测试保留（终态检测逻辑不变）

src/test/integration/
└── chat_sse_smoke.rs ← 冒烟覆盖说明更新（redis 链路用例保留 + 就绪事件覆盖归口说明）
```

---

## 核心定义（测试用例清单）

### 1. agui_schema.rs — 就绪事件 wire 形态

```rust
#[test]
fn 就绪事件_序列化为raw且内层type正确() {
    // subscription_ready_raw(42) 序列化后：
    //   json["type"] == "RAW"
    //   json["event"]["type"] == "subscription-ready"（SUBSCRIPTION_READY_EVENT_TYPE）
    //   json["event"]["conversationId"] == "42"（string，ADR-015 一致性）
    //   json["source"] == "gateway"
}

#[test]
fn 就绪事件_不携带sequence扩展字段() {
    // 序列化结果不含 "sequence" / "sessionId" / "turn" 键
    // （就绪事件为订阅首事件，不编排序键，见步骤 01 设计要点 5）
}
```

### 2. chat_handler.rs — 受理响应 DTO 序列化

```rust
#[test]
fn 受理响应_雪花id序列化为string() {
    // ChatAcceptResponse { conversation_id: 7493858466738606083, job_id: 7493858466738606112, ... }
    //   json["conversationId"] == "7493858466738606083"（string）
    //   json["jobId"] == "7493858466738606112"（string）
    //   json["status"] == "accepted"
    //   json["jobType"] == "run"
}
```

> 既有 `extract_input_text` / `build_extra` 用例全部保留——这两个纯函数在本计划中零改动，保留即回归验证。

### 3. sse_bridge.rs — 终态检测回归

```rust
// is_terminal 用例全部保留（RUN_FINISHED / RUN_ERROR 终态、TEXT_MESSAGE_CONTENT /
// RUN_STARTED / TOOL_CALL_START 非终态）——bridge 改造不触碰终态检测逻辑，
// 保留用例锁定「终态关流」语义不回归。
```

### 4. integration/chat_sse_smoke.rs — 冒烟覆盖更新

- **保留**：`pg队列_run模式写入字段正确` / `pg队列_resume模式写入字段正确`（DB 写入链路不变，ADR-026 零改动 worker/队列侧）、`sse桥接_redis事件透传为sse_data行`（redis 发布链路不变）、`sse终态检测验证`。
- **更新**：模块头注释补充说明——POST /chat 响应已从 SSE 改为 JSON 受理响应（`ChatAcceptResponse`），事件消费统一走 GET /chat/stream；就绪事件 wire 形态由单元层（agui_schema.rs）覆盖，bridge 端到端（首条 data = 就绪事件）依赖活体 Redis，见步骤 07 手工验收。

---

## 调用关系

```
agui_schema.rs ──► subscription_ready_raw（步骤 01，纯函数）
chat_handler.rs ──► ChatAcceptResponse（步骤 01，纯序列化）
sse_bridge.rs   ──► is_terminal（步骤 02，保留函数）
chat_sse_smoke.rs ──► operator::insert / publisher::publish / is_terminal（活体 PG + Redis，#[ignore]）
```

---

## 设计要点

1. **纯函数单测优先**：`subscription_ready_raw`（纯构造）与 `ChatAcceptResponse`（纯序列化）都是无 IO 的确定性函数，单测即可完整锁定 wire 形态——这是「bridge 注入格式漂移」与「雪花 ID 精度回归」两个高风险点的最便宜防线。

2. **测试归口红线**：新增断言全部写入 `src/test/unit/` 既有文件（按功能点归口：AG-UI wire 类型 → agui_schema.rs；chat handler/DTO → chat_handler.rs），`mod.rs` 仅登记不堆测试（test-rule §1/§2）。

3. **保留即回归**：`is_terminal`、`extract_input_text`、`build_extra` 三个既有测试**零改动保留**——步骤 02/03 明确这些函数逻辑不变，保留用例直接构成回归护栏，不新增重复断言。

4. **集成层说明更新而非新增重活**：`chat_sse_smoke.rs` 的 DB 写入与 redis 发布链路在本计划中零改动（ADR-026 收敛 gateway HTTP 层），仅需更新模块头注释与新响应形态对齐；bridge 端到端（就绪事件为首条 data）需要 HTTP 层起服验证，归入步骤 07 的手工验收而非 `#[ignore]` 集成测试（避免引入脆弱的整服测试基建）。

5. **中文命名**：测试函数沿用项目中文命名风格（如 `就绪事件_序列化为raw且内层type正确`），断言用 `assert_eq!` / `assert!` 明确断言点（test-rule §3）。
