# 步骤 3：gateway 读流/补发逻辑零改动核对

> 文件：`src/gateway/service/sse.rs`（只核对，不改）
> 依赖：[步骤 2](./02-agent-turn-boundary-expire.md)

---

## 目标

核对 gateway 的实时轮询与运行态补发逻辑在「turn 落库后 60s 自然过期」方案下**无需改动**，并明确其正确性依据。

---

## 涉及路径核对

### 1. 实时轮询 `realtime_loop`（[sse.rs#L147-L176](file:///Users/rich/Workspace/Rust/fac-ai-rs/src/gateway/service/sse.rs#L147-L176)）

- 结论：**不改**。
- 依据：`xread` 返回空（含"流已过期/不存在"）时走 `entries.is_empty() => sleep`，本方案恰恰**消除了主动 DEL 造成的"有事件却读到空"**——改 TTL 后流在 60s 内持续存在于 Redis，gateway XREAD 能读到 turn 收尾事件；60s 到期后流自然消失，`xread` 仍返回空、照常 sleep，语义与现状一致（读空→等新事件）。**不存在需要 gateway 区分"空"与"删"的新逻辑**。

### 2. 运行态补发 `create_agui_sse_stream` running 分支（[sse.rs#L82-L119](file:///Users/rich/Workspace/Rust/fac-ai-rs/src/gateway/service/sse.rs#L82-L119)）

- 结论：**不改**（`xrange_all` 读到什么重放什么，天然按流现状）。
- 依据：补发读 `xrange_all(pool, cid)`，流不存在返回空列表 → 分支进入「流空 → 仅补 RUN_STARTED」；流存在（且是当前 turn，因步骤 2 已切 turn 前 DEL）→ 原样重放。**跨 turn 混流不会出现在补发路径**（agent 侧已隔离），故 gateway 无需额外的 turn 坐标过滤逻辑。
- 边界确认：60s 保留期内若前端恰好在「上一 turn 刚落库、下一 turn 未开始」时订阅 running 会话，`xrange_all` 读到的是上一 turn 残留流（含收尾事件），会原样重放——**这是可接受的**：上一 turn 已落库、前端本就该有这些事件，重放后前端 reducer 幂等去重（ADR-049 决策 6「重复接收由前端 reducer 消解」），不会重复展示工具调用。

### 3. 终态关闭 `is_terminal`（[sse.rs#L164](file:///Users/rich/Workspace/Rust/fac-ai-rs/src/gateway/service/sse.rs#L164)）

- 结论：**不改**。TTL 方案不影响读流后按 `RUN_FINISHED` / `RUN_ERROR` 关闭连接的既有逻辑。

---

## 设计要点

1. **本方案收益点在 agent 侧，gateway 完全透明**：名面上 gateway「读空即 sleep」的盲区依旧存在（无法区分空/删），但因为我们不再主动删、只靠 TTL 过期，读空盲区不再导致事件丢失——事件在 60s 内持续可读，够 gateway 读完收尾。这是"改源头、不补下游"的典型设计。
2. **补发重放旧 turn 残留是安全的多发**：语义上属于"已落库消息的重复实时推送"（当前 turn 未落盘补发的范围外但无害），前端 reducer 幂等化解，无需 gateway 判断 turn 归属。
3. **零改动 = 低回归**：gateway 是多实例横向扩展的核心路径，不动它风险最小，符合 ADR-051「最小侵入」理由。