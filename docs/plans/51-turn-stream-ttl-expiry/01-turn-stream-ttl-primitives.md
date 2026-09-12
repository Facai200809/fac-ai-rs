# 步骤 1：turn_stream 短 TTL 置位原语与 turn 坐标辅助

> 文件：`src/shared/redis/turn_stream.rs`
> 依赖：无

---

## 目标

为「turn 落库后置 60s TTL 自然过期」提供原语能力：**可设置任意秒数 TTL** 的流置位函数，以及**从事件载荷解析 turn 坐标**的辅助，供 agent 侧 turn 边界隔离与 gateway 侧混流过滤复用。

---

## 模块结构

```
src/shared/redis/
├── mod.rs          ← 登记 turn_stream（既有）
└── turn_stream.rs  ← 新增 set_expire(任意秒)；stream_event_turn(解析 turn 坐标)
```

---

## 核心定义

```rust
/// 可将 turn stream 的 TTL 设为指定秒数（供 turn_end 置 60s 短过期）
///
/// - key 不存在时 EXPIRE 返回 0（无副作用，静默成功）
/// - 复用内部 CMD_TIMEOUT 超时封装
pub async fn set_expire(pool: &Pool, conversation_id: i64, secs: u64) -> anyhow::Result<()> { ... }

/// 从一条事件 JSON 载荷解析其 turn 坐标（混流过滤用）
///
/// - AG-UI 事件外层 envelope 可能带 turn/threadId 等元字段；若无法解析返回 None
/// - 用途：gateway 补发/agent turn 边界据此区分「是否属于当前进行中 turn」
pub fn event_turn(event_json: &str) -> Option<u64> { ... }
```

---

## 调用关系

```
stream_sink (agent) turn_end
      │ set_expire(pool, cid, 60)   ← 替代原 del() 的「置短过期」
      ▼
turn_stream::set_expire
```

```
gateway sse 补发过滤（可选）
      │ event_turn(&e.event_json)   ← 判断事件属哪个 turn
      ▼
turn_stream::event_turn
```

---

## 设计要点

1. **`set_expire` 代替 `del` 作 turn 收尾主路径**：语义从「立即删流」变为「置 60s 短过期、让 Redis 到期自然回收」。`EXPIRE` 对不存在的 key 返回 0 而非报错，天然幂等、无副作用。
2. **既有 600s `TURN_STREAM_TTL_SECS` 保留**：继续作 `xadd` / `set_run_meta` 的**兜底 TTL**（异常未清理时的最后防线），不被本次改动替换——60s 是 turn 收尾主动置的短窗，600s 是异常兜底，两者职责不同。
3. **常量下沉**：新增 `pub const TURN_TTL_EXPIRE_SECS: u64 = 60;`（置于 turn_stream，agent 引用同一常量，避免魔法数散落）。
4. **`event_turn` 只做尽力解析**：事件载荷为 AG-UI JSON 字符串，外层信封携带 turn 坐标的字段名以实测为准（避免过度假设），解析失败返回 `None` 即视为「未知 turn」，调用方按保守策略过滤。
5. **最小接口面**：不新增无关函数；`exists` / `xrange_all` / `del` 保持原语义（`del` 仍用于 turn 切换重建与会话收口全清）。