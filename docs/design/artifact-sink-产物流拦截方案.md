# ArtifactSink 产物流拦截方案设计

> **状态**：设计讨论稿（待确认后建档 ADR + 实现计划）
> **日期**：2026-08-09
> **关联**：ADR-007（AG-UI wire 格式）、ADR-012（AG-UI 协议合规红线）、coding-rule.md §13

---

## 一、背景与目标

### 1.1 问题

项目通过工具调用（如 `write_artifact_file`）输出产物文件（HTML 攻略、数据报告等）。当前流式管道只有标准 AG-UI 事件（`TOOL_CALL_*`），前端无法区分"这是产物"还是"这是普通工具调用"，也无法获得产物的结构化元信息（类型、文件名等）。

### 1.2 目标

在不改变现有主流量的前提下，旁路监听工具调用流，按用户配置的 DSL 规则匹配并转译为自定义产物事件，经 AG-UI `RAW` 事件送达前端。

### 1.3 设计约束

- **不拦截、不阻塞主流**：标准 `TOOL_CALL_*` 事件实时原样输出，不受 ArtifactSink 影响。
- **旁路独立 ID**：产物事件使用独立 messageId，不复用 tool_call_id，前端可区分两套事件流。
- **DSL 驱动**：匹配规则由前端用户填表配置，持久化到 DB，agent 启动时加载。
- **AG-UI 协议合规**：产物事件经 `AgentStreamEvent::Custom` → `AguiEvent::Raw` 翻译为标准 RAW 事件（ADR-012）。
- **不热更新**：agent 启动时加载规则一次，运行中不变。

---

## 二、整体架构

### 2.1 装饰器组合

```
LoopEngine 持有 event_sink: Arc<dyn StreamEventSink>
                                        │
                                  ArtifactSink（装饰器）
                                  ├── inner: Arc<RedisStreamSink>  ← 唯一的 redis 发布出口
                                  │
                    emit(event)  │
                     ├──► inner.emit(event)        ← 主流量：原样透传，实时
                     └──► self.process(event)       ← 旁路：积累解析，匹配后回注
                              └── 匹配成功 → inner.emit(Custom)  ← 回注（非 redis 直发）
```

- **LoopEngine 零改动**：它只看到一个 `dyn StreamEventSink`。
- **RedisStreamSink 零改动**：它是 inner，所有 redis PUBLISH 仍只从这里出去。
- **ArtifactSink 是装饰器**：主流量先透传给 inner，旁路异步积累解析，匹配成功后把 `Custom` 事件回注给 inner。

### 2.2 事件流时序

```
ToolStart { message_id: "call_abc", tool_name: "write_artifact_file" }
    │
    ├──► RedisStreamSink → TOOL_CALL_START { toolCallId: "call_abc" }          （实时）
    └──► ArtifactSink: tool_name 命中规则？
          └── 是 → "call_abc" 进入待判定跟踪列表

ToolDelta { message_id: "call_abc", delta: '{"type":"class' }                   （增量片段）
    │
    ├──► RedisStreamSink → TOOL_CALL_ARGS { toolCallId: "call_abc" }           （实时）
    └──► ArtifactSink: call_abc 在跟踪列表
          └── buffer += delta（积累，不立即解析）

ToolDelta { message_id: "call_abc", delta: '-plan","filename":"攻略.html' }
    │
    ├──► RedisStreamSink → TOOL_CALL_ARGS                                      （实时）
    └──► ArtifactSink: buffer 积累达到阈值 → 尝试解析
          └── JSON 增量解析：args.type = "class-plan" → 匹配规则！
              ├── 分配独立 artifact_id = UUID
              ├── 回注 Custom { event_type: "artifact-class-plan-start", payload: { artifact_id } }
              └── 进入"产物输出"状态

ToolDelta { message_id: "call_abc", delta: '","content":"<html><body>' }
    │
    ├──► RedisStreamSink → TOOL_CALL_ARGS                                      （实时）
    └──► ArtifactSink: 提取 content 增量
          └── 回注 Custom { event_type: "artifact-class-plan-content",
                            payload: { artifact_id, delta: "<html><body>" } }

ToolEnd { message_id: "call_abc" }
    │
    ├──► RedisStreamSink → TOOL_CALL_END                                       （实时）
    └──► ArtifactSink: 完整 args 解压
          └── 回注 Custom { event_type: "artifact-class-plan-end",
                            payload: { artifact_id, filename: "攻略.html",
                                       type: "class-plan", content: "<html>..." } }
```

### 2.3 前端收到的 wire 事件（完整序列）

```jsonl
// 标准流量（实时，messageId = tool_call_id）
{"type":"TOOL_CALL_START","toolCallId":"call_abc","toolCallName":"write_artifact_file",...}
{"type":"TOOL_CALL_ARGS","toolCallId":"call_abc","delta":"{\"type\":\"class",...}
{"type":"TOOL_CALL_ARGS","toolCallId":"call_abc","delta":"-plan\",\"filename\":\"攻略.html",...}
{"type":"TOOL_CALL_ARGS","toolCallId":"call_abc","delta":"\",\"content\":\"<html><body>",...}
{"type":"TOOL_CALL_END","toolCallId":"call_abc",...}

// 产物流量（延迟到达，event.type 前缀 = artifact-class-plan，独立 artifact_id）
{"type":"RAW","event":{"type":"artifact-class-plan-start","artifactId":"a1b2c3..."},"source":"artifact"}
{"type":"RAW","event":{"type":"artifact-class-plan-content","artifactId":"a1b2c3...","delta":"<html><body>"},"source":"artifact"}
{"type":"RAW","event":{"type":"artifact-class-plan-content","artifactId":"a1b2c3...","delta":"<h1>攻略</h1>"},"source":"artifact"}
{"type":"RAW","event":{"type":"artifact-class-plan-end","artifactId":"a1b2c3...","filename":"攻略.html","type":"class-plan","content":"<html>..."},"source":"artifact"}
```

**前端消费策略**：
- 标准 `TOOL_CALL_*` → 基础工具调用渲染（实时进度）
- `RAW { source: "artifact" }` → 产物专用渲染（延迟到达，按 `event.type` 前缀路由到不同产物组件）

---

## 三、DSL 规则设计

### 3.1 规则 JSON 结构

```json
{
  "match": {
    "tool_name": "write_artifact_file",
    "args": { "type": "class-plan" }
  },
  "output": {
    "event_prefix": "artifact-class-plan",
    "stream_field": "content"
  }
}
```

### 3.2 字段语义

| 字段 | 类型 | 说明 |
|------|------|------|
| `match.tool_name` | string | ToolStart 时比对 `AgentStreamEvent::ToolStart.tool_name`；命中则 message_id 进入待判定跟踪列表 |
| `match.args` | object | ToolDelta 积累解析后比对（键值匹配，非完整 JSON 等价）；**空 `{}` 表示不校验 args，仅凭 tool_name 匹配** |
| `output.event_prefix` | string | 生成的自定义事件 type 前缀，拼接 `-start` / `-content` / `-end` |
| `output.stream_field` | string? | 从 args 中流式输出的字段名（如 `content`）；**为空则不输出 content 事件，只输出 start + end** |

### 3.3 匹配策略（保守匹配）

```
状态机：idle → pending → active → done

idle:
  收到 ToolStart → 检查 tool_name 是否在规则的 match.tool_name 集合中
    ├── 命中 → buffer 清空，进入 pending
    └── 未命中 → 忽略（不跟踪）

pending:
  收到 ToolDelta → buffer += delta
    └── buffer 长度达到阈值（20 次 delta）或检测到 args 闭合
        → 尝试 JSON 增量解析
          ├── 解析成功 + args 匹配规则 → 分配 artifact_id，发 start，进入 active
          ├── 解析成功 + args 不匹配 → 移出跟踪，回到 idle
          └── 解析失败（JSON 不完整）→ 继续积累

active:
  收到 ToolDelta → 从 buffer 提取 stream_field 增量 → 发 content
  收到 ToolEnd → 解压完整 args → 发 end → 回到 idle

任意状态收到 StreamEnd / StreamError → 清空所有跟踪状态
```

---

## 四、数据模型

### 4.1 DB 表 `agent_artifact_rules`

```sql
CREATE TABLE agent_artifact_rules (
    id              BIGINT PRIMARY KEY,           -- 雪花 ID
    tenant_id       BIGINT NOT NULL,              -- 租户隔离
    match_tool_name VARCHAR(100) NOT NULL,        -- match.tool_name
    match_args      JSONB NOT NULL DEFAULT '{}',  -- match.args，如 {"type":"class-plan"}
    event_prefix    VARCHAR(200) NOT NULL,        -- output.event_prefix
    stream_field    VARCHAR(100),                 -- output.stream_field（可空）
    enabled         BOOLEAN NOT NULL DEFAULT TRUE,
    created_at      BIGINT NOT NULL,
    updated_at      BIGINT NOT NULL,
    deleted_at      BIGINT                         -- 软删除
);
```

- 索引：`(tenant_id)` + `(tenant_id, enabled)` —— agent 加载时按 tenant 查全部 enabled 规则。
- 每行一条规则，多条规则对应同一个 agent 的多个产物类型。

### 4.2 查询接口（shared 层）

```
位置：shared/db/artifact_rule_reader.rs（新建）
方法：pub async fn list_by_tenant(tenant_id: i64) -> Vec<ArtifactRule>
```

agent 启动装配时调用，传入 tenant_id 查规则列表，实例化 ArtifactSink。

---

## 五、代码变更清单

### 5.1 新增

| 文件 | 职责 |
|------|------|
| `shared/schema/artifact.rs` | `ArtifactRule` DTO（规则结构体，对应 DSL JSON） |
| `shared/db/artifact_rule_reader.rs` | 按 tenant_id 查 enabled 规则列表 |
| `shared/models/agent_artifact_rule.rs` | sea-orm Entity（`entity_base_with_tenant!`） |
| `agent/provider/artifact_sink.rs` | ArtifactSink 装饰器 + JSON 增量解析状态机 |
| `migration/m20260809_000001_agent_artifact_rules.rs` | 建表迁移 |

### 5.2 修改

| 文件 | 变更 |
|------|------|
| `shared/schema/stream.rs` | `AgentStreamEvent` 新增 `Custom` 变体 |
| `agent/provider/stream_sink.rs` | `on_event` 新增 `Custom → Raw` 翻译分支 |
| `agent/repl.rs`（或装配处） | 持久化模式装配时：查规则 → 有规则则用 `ArtifactSink` 包装 `RedisStreamSink` |

### 5.3 AgentStreamEvent::Custom 变体

```rust
// shared/schema/stream.rs — AgentStreamEvent 新增
/// 自定义产物事件（ArtifactSink 产出，翻译为 AG-UI RAW）
///
/// source 固定为 "artifact"（本链路专用，不做自定义）。
Custom {
    /// 自定义事件 type（如 "artifact-class-plan-start"）
    event_type: String,
    /// 事件载荷（start 带 artifact_id；content 带 artifact_id + delta；end 带完整 args）
    payload: Value,
},
```

### 5.4 on_event 翻译分支

```rust
// stream_sink.rs — RunState::on_event 新增
AgentStreamEvent::Custom { event_type, payload } => {
    // source 写死 "artifact"——本链路专用，不做自定义
    let mut event = serde_json::json!({ "type": event_type });
    if let Some(obj) = payload.as_object() {
        for (k, v) in obj {
            event[k] = v.clone();
        }
    }
    vec![wrap(AguiEvent::Raw {
        event,
        source: Some("artifact".into()),
    })]
}
```

### 5.5 ArtifactSink 核心结构

```rust
/// 产物流拦截装饰器——旁路监听 ToolCall，按 DSL 规则转译为产物事件
///
/// 包装内层 sink（RedisStreamSink），主流原样透传，旁路通过 mpsc channel
/// 异步处理，不阻塞主流。redis 发布出口仍只有内层 RedisStreamSink。
pub struct ArtifactSink {
    /// 内层 sink（唯一 redis 发布出口）
    inner: Arc<dyn StreamEventSink>,
    /// 旁路 channel sender（推入事件给独立消费 task）
    sender: mpsc::UnboundedSender<AgentStreamEvent>,
}

/// 编译后的规则（启动时从 DB 规则列表编译）
struct CompiledRule {
    match_tool_name: String,
    match_args: Map<String, Value>,
    event_prefix: String,
    stream_field: Option<String>,
}

/// 旁路消费者——独立 task 内运行，串行处理保证事件顺序
struct ArtifactProcessor {
    rules: Vec<CompiledRule>,
    /// 跟踪状态（message_id → 跟踪上下文）
    tracker: HashMap<String, TrackContext>,
}

/// 单个工具调用的跟踪上下文
struct TrackContext {
    state: TrackState,          // Pending / Active
    rule: CompiledRule,         // 匹配到的规则
    artifact_id: String,        // 独立 ID（Active 时分配）
    buffer: String,             // args 累积 buffer
    last_stream_len: usize,     // 上次提取的 stream_field 长度（增量做差）
    delta_count: usize,         // delta 计数（达到阈值才解析）
}
```

### 5.6 JSON 增量解析器（手写状态机）

```
目标：在可能不完整的 JSON 字符串中，提取指定字段的值。

输入：buffer（累积的 JSON 片段）+ 字段名列表
输出：字段名 → 值（如果该字段在 buffer 中已完整）

实现要点：
1. 扫描 buffer，找到 "fieldname":" 模式
2. 从值开始位置捕获字符串内容（处理转义 \" \\ \n \t 等）
3. 遇到未闭合的引号 → 字段值不完整，返回 None
4. 提取成功后返回值字符串

这个状态机约 100-150 行，精确可控。
```

---

## 六、装配流程

```
agent 启动（持久化模式）
    │
    ├── 查规则：artifact_rule_reader::list_by_tenant(tenant_id)
    │
    ├── 规则列表为空 → RedisStreamSink 直接装配（零开销，与现状一致）
    │
    └── 规则列表非空
        ├── 编译规则：Vec<ArtifactRule> → Vec<CompiledRule>
        ├── 构造：ArtifactSink { inner: RedisStreamSink, rules, tracker }
        └── LoopEngine 持有 ArtifactSink（作为 Arc<dyn StreamEventSink>）

纯内存模式（测试）：NoopSink 直接装配，不加载规则。
```

---

## 七、并发与顺序保证

### 7.1 mpsc channel 解耦（主流与旁路真并发）

ArtifactSink 内部通过 `tokio::sync::mpsc::UnboundedSender` 将旁路处理与主流解耦：

```
Provider chunk
    │
    ▼
ArtifactSink.emit(event)
    │
    ├──► inner.emit(event).await       ← 主流：透传 redis（毫秒级），await 完即返回
    │
    └──► sender.send(event)            ← 旁路：推入 channel（纳秒级，非阻塞，立即返回）
              │
              ▼
        ┌─────────────────────────────────────┐
        │  独立 tokio task（单消费者）           │
        │                                     │
        │  while let Some(event) = recv() {   │  ← 串行消费，保证产物事件顺序
        │      processor.process(event)       │  ← 积累解析、状态机
        │      → 匹配成功 → inner.emit(Custom) │  ← 回注 redis
        │  }                                 │
        └─────────────────────────────────────┘
```

ArtifactSink 的 `emit` 实现：

```rust
#[async_trait]
impl StreamEventSink for ArtifactSink {
    async fn emit(&self, event: AgentStreamEvent) -> anyhow::Result<()> {
        // 1. 主流：先透传，await 完即返回
        self.inner.emit(event.clone()).await?;

        // 2. 旁路：推入 channel（UnboundedSender::send 是同步方法，不 await，纳秒级）
        let _ = self.sender.send(event);

        Ok(())
    }

    fn set_coord(&self, batch: usize, turn: usize) {
        self.inner.set_coord(batch, turn);
    }
}
```

构造时 spawn 独立消费 task：

```rust
impl ArtifactSink {
    pub fn new(inner: Arc<dyn StreamEventSink>, rules: Vec<CompiledRule>) -> Self {
        let (sender, mut receiver) = mpsc::unbounded_channel();

        // spawn 旁路消费 task——独立运行，不阻塞 emit
        let inner_clone = inner.clone();
        tokio::spawn(async move {
            let mut processor = ArtifactProcessor::new(rules);
            while let Some(event) = receiver.recv().await {
                if let Some(customs) = processor.process(&event) {
                    for custom in customs {
                        if let Err(e) = inner_clone.emit(custom).await {
                            tracing::warn!(error = %e, "产物事件回注失败");
                        }
                    }
                }
            }
            // sender drop 时 receiver.recv() 返回 None，task 自然退出
        });

        Self { inner, sender }
    }
}
```

### 7.2 为什么用 mpsc channel

| 方案 | 问题 |
|------|------|
| 直接 `tokio::spawn` 每次处理 | 多个 spawn 的处理顺序不可控，产物事件 start/content/end 可能乱序 |
| `Mutex<HashMap>` 锁 + spawn | 锁竞争 + spawn 调度不确定性，仍有乱序风险 |
| **mpsc channel（单消费者）** | **保证 FIFO 顺序**，emit 端只做非阻塞 send，消费端串行处理 |

mpsc channel 的消费者是单 task 串行 `recv()`，天然保证事件顺序：先处理的 ToolStart 一定先于后续 ToolDelta 的处理结果，产物事件 start → content → end 顺序不会被打破。

### 7.3 真正并发的保证

| 维度 | 保证 |
|------|------|
| 主流延迟 | emit 只多了一个 `sender.send()`（纳秒级，非阻塞），几乎不影响 provider 消费流的速度 |
| 旁路独立性 | 积累解析、状态机、JSON 提取全在独立 task 里跑，不阻塞主流 |
| 产物事件顺序 | 单消费者串行处理，FIFO 保证 |
| 产物事件回注 | 匹配成功后经 inner.emit 发到 redis，与主流事件共享 sequence 递增 |

### 7.4 产物事件的 sequence

回注的 Custom 事件经 RedisStreamSink 时会获得独立的递增 sequence，不影响主流事件的 sequence 连续性。

### 7.5 纯内存模式

NoopSink 路径不经过 ArtifactSink（装配时不包装），测试不受影响。

---

## 八、边界与限制

| 场景 | 行为 |
|------|------|
| 规则列表为空 | ArtifactSink 不装配，RedisStreamSink 直接用（零开销） |
| tool_name 不匹配任何规则 | 不跟踪，事件原样透传 |
| args.type 不匹配 | 移出跟踪列表，后续 delta 不再处理 |
| JSON 损坏 / 无法解析 | buffer 继续积累，直到 ToolEnd 时放弃（发 warn 日志） |
| ToolEnd 时仍在 pending 状态 | 放弃，移出跟踪（规则匹配失败） |
| 同一 tool_name 匹配多条规则 | 取第一条匹配的规则（args 匹配优先） |
| StreamError 中断 | 清空所有跟踪状态 |

---

## 九、后续步骤

1. **确认本设计方案** → 建档 ADR-013
2. **ADR 建档后** → `/mas-plan` 拆分实现计划
3. **实现计划确认后** → `/mas-coding` 落地代码
