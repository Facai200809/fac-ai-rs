# 步骤 4：api-contract 补充 + 测试归口

> 文件：`spec/api-contract.md` + `src/test/unit/turn_stream.rs`（+ `src/test/` 相关）
> 依赖：[步骤 1](./01-turn-stream-ttl-primitives.md)、[步骤 2](./02-agent-turn-boundary-expire.md)、[步骤 3](./03-gateway-unchanged-verify.md)

---

## 目标

将「turn 落库后 60s 自然过期 + 切 turn 前 DEL 重建」的清理策略落实到行为契约（api-contract），并把新原语/生命周期行为纳入测试归口（`src/test/`）。

---

## 模块结构

```
spec/api-contract.md     ← 补充 run 态订阅补发契约中 turn 流清理策略描述
src/test/
├── redis/connect.rs     ← 既有 redis 测试连接（复用）
└── unit/turn_stream.rs  ← 新增 set_expire / event_turn / 切 turn 清理用例
```

---

## 核心定义（测试用例伪代码）

```rust
// src/test/unit/turn_stream.rs 新增用例（沿用既有 pool 连接方式）

/// set_expire：置短 TTL 后流在指定秒后过期、`exists` 返回 false
async fn set_expire_过期后流消失() { ... }

/// set_expire：key 不存在时静默成功（EXPIRE 0 不报错）
async fn set_expire_key不存在幂等() { ... }

/// event_turn：从 AG-UI 事件 JSON 载荷解析 turn 坐标
async fn event_turn_解析坐标() { ... }
async fn event_turn_无坐标返回None() { ... }

// src/test/unit/sink_turn_boundary.rs（新增，若需覆盖 agent turn 边界）
/// 切 turn：新 turn 首事件先 DEL 旧流再重建，current_turn 更新
async fn turn切换先DEL再XADD() { ... }
```

---

## 调用关系（契约补充点）

```
api-contract.md §「运行态订阅补发」第 4 条
      │ 补充：
      ▼
「turn 流的清理策略：turn 落库后不再立即 DEL，而置 60s 短 TTL 自然过期；
  新 turn 首个事件前由 agent DEL 重建当前流，隔离已结束 turn（ADR-051）。
  60s 保留期内订阅 running 会话可能重放已落库旧 turn 残留事件，
  前端 reducer 幂等去重，不重复展示。」
```

---

## 设计要点

1. **契约只补「清理策略」，不补新事件类型**：ADR-051 不引入新 wire；契约第 438 行「未落盘单 turn 事件流原样重放」表述保持，仅补充 turn 流生命周期与混流容忍说明，遵守 ADR-012（AG-UI 合规）与 spec 更新方法论（facai-contract）。
2. **测试归口红线**：新用例全部进 `src/test/`，业务源码零散落测试（test-rule §1）。redis 相关用例复用既有测试连接工具，不新造连接基建。
3. **清晰覆盖三类行为**：
   - 原语层：`set_expire` 过期语义 + 幂等；
   - 解析层：`event_turn` 正/反例；
   - 生命周期层：切 turn「先 DEL 再 XADD」的时序。
4. **验收方式**：
   - 单元：`cargo test --test`（redis 用例需本地/远程 Redis 可用）；
   - 集成语义：人工/冒烟确认 `conversation_id` 实例上，turn 收尾 `tool-call-result/end` 经 SSE 实时到达，不再出现 loading 卡死。
   - 全量：`cargo build && cargo test`。