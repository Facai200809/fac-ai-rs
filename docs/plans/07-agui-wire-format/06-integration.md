# 步骤 6：集成验证

> 文件：无（验证步骤）
> 依赖：步骤 1~5 全部完成

---

## 目标

验证整个改造闭环：全量编译与测试通过、依赖方向无越界、契约同步检查通过、
真实 redis 通道载荷为 AG-UI 事件 JSON、CLI 终端输出与改造前一致。

---

## 验证清单

### 6.1 编译与单元测试

```bash
cargo test          # 全量：单元 + 集成
cargo clippy        # 静态检查（若项目 CI 使用）
```

预期：
- 步骤 1~3 新增/修改的单测全部通过（agui_schema / agui_sink / repl_stream）。
- 无编译警告（新增 use 均被使用，无未登记模块）。

### 6.2 依赖方向红线自检（`rules/coding-rule.md` §9，应全部无输出）

```bash
grep -rn -E "use crate::(agent|gateway|worker|cli)" src/shared/
grep -rn -E "use crate::shared::(config|schema|logger)::" src/shared/config/ src/shared/schema/ src/shared/logger/
grep -rn "use crate::shared::db" src/shared/models/
grep -rn "use crate::shared::models" src/shared/db/
```

特别确认：`src/shared/schema/agui.rs` 中**不得**出现 `use crate::shared::schema::stream`（叶子同层互不依赖）。

### 6.3 测试归口自检（`rules/test-rule.md` §4，应无输出）

```bash
grep -rn "#\[test\]" src/test/*/mod.rs
grep -rn -E "dbg!|println!\(.*debug|todo!\(" src/test/ src/
```

确认：`agui_schema.rs` / `agui_sink.rs` 已在 `src/test/unit/mod.rs` 登记；
业务源码（stream_sink.rs / repl.rs / agui.rs）中无散落 `#[test]`。

### 6.4 契约同步检查

```bash
bash .agents/skills/mas-selfcheck/scripts/selfcheck.sh --fast
```

预期：契约同步检查通过（步骤 4 的 spec 更新无 WARN）；ADR 索引自检通过（步骤 5）。

### 6.5 运行时验证（真实 redis）

前置：本地 redis 可用（`config.toml` 配置连接）。

```bash
# 终端 1：订阅通道观察载荷
redis-cli SUBSCRIBE agent:stream:{N}        # N = 目标 conversation_id

# 终端 2：触发一轮推理（持久化模式）
mas agent run "介绍一下你自己" --conversation-id N
```

预期：
- 通道上每条载荷为 AG-UI 事件 JSON：
  - 首事件 `{"type":"RUN_STARTED","threadId":"N","runId":"run_xxx",...}`
  - 文本事件 `{"type":"TEXT_MESSAGE_START",...}` → `TEXT_MESSAGE_CONTENT`（delta 原样）→ `TEXT_MESSAGE_END`
  - 工具调用（若模型触发）`TOOL_CALL_START` → `TOOL_CALL_ARGS`（JSON 片段）→ `TOOL_CALL_END`
  - 结束事件 `{"type":"RUN_FINISHED","threadId":"N","runId":"run_xxx","outcome":{"type":"success"},"stopReason":"..."}`
  - 每载荷带 `sequence`（递增）、`sessionId`、`turn`
- 不再出现 `StreamEventEnvelope` 格式载荷（`"type":"stream_start"` 等 snake_case type）。
- 第二轮推理（同一 conversation 再跑一次）`RUN_STARTED.parentRunId` = 第一轮 runId（血缘链）。
- 异常场景（可选）：断网/错误 provider 触发 `RUN_ERROR {"type":"RUN_ERROR","message":"..."}` 后本轮结束。

### 6.6 CLI 输出一致性

```bash
# 改造前基线（若可回滚验证）与改造后对比：
mas agent run "x" --conversation-id N   # 终端渲染：文本直接输出、[思考] 灰、[工具] 青、错误红
```

预期：终端输出与改造前**逐字符一致**（渲染映射见步骤 3，未改变任何显示文本）。

### 6.7 回归确认

- `mas agent run` 纯内存模式（不带 `--conversation-id`）：`NoopSink` 路径零改动，行为不变。
- 挂起/恢复（`ask_user` → `mas agent resume`）：LoopEngine 与 sink 接口未动，语义不变（wire 只影响流式展示，不影响决策）。

---

## 调用关系

```
步骤 6 集成验证
   ├─ 6.1 cargo test / clippy          → 代码正确性
   ├─ 6.2 / 6.3 红线自检命令            → 架构合规
   ├─ 6.4 mas-selfcheck --fast         → 契约 + ADR 同步
   ├─ 6.5 redis 载荷实测               → wire 格式正确（核心验收）
   └─ 6.6 / 6.7 CLI 输出与回归         → 用户体验不变
```

---

## 设计要点

1. **为什么用真实 redis 而非单测模拟**：wire 格式是线上契约，单测只锁序列化形状与翻译逻辑；
   `PUBLISH` 载荷的端到端正确性（channel 名 + JSON + 顺序）必须实测确认（设计文档步骤 5 验证项）。
2. **为什么要求第二轮验证 parentRunId**：血缘链是 sink 内存态行为，单测已覆盖；实测确认跨 CLI 进程的
   sink 生命周期（每轮新建 sink → 血缘仅存在于单进程内一轮 run 之间——注意：**每次 `mas agent run` 是新进程，
   新 sink，parentRunId 为 None**；血缘链验证应在同一进程的多轮（REPL）中观察，若 CLI 单次 run 无法观察，
   以 REPL 多轮对话或单测为准，实测项相应调整）。
3. **回归以"输出一致"为验收而非功能新增**：本计划是纯载荷格式替换，任何用户可见行为变化都视为回归失败。
4. **异常场景为可选项**：`RUN_ERROR` 路径单测已覆盖（步骤 2），实测断网场景成本高，标注可选。

---

## 验收结论

全部 6.1~6.7 通过后，本计划完成。交付物汇总：

| 交付物 | 位置 |
|--------|------|
| AG-UI wire 类型 | `src/shared/schema/agui.rs`（+ `mod.rs` 登记） |
| sink 翻译层 | `src/agent/provider/stream_sink.rs`（RunState + on_event + emit 改造） |
| CLI 消费端 | `src/cli/repl.rs`（render_stream_event + StreamRenderer） |
| 测试 | `src/test/unit/agui_schema.rs` / `agui_sink.rs` / `repl_stream.rs`（更新） |
| 契约 | `spec/agent-contract.md` §6（AG-UI wire 契约） |
| 决策 | `decisions/007-ag-ui-wire-format.md`（+ README 索引） |
