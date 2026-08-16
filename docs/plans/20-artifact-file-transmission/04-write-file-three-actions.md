# 步骤 4：write_file 完整成功后三动作（单发事件 + artifact 消息 + paths 收集）

> 文件：`src/agent/loop_engine.rs`
> 依赖：[步骤 1](./01-shared-types.md)（Artifact 块 / 构造器 / 常量 / 路径工具，方案 A 已确认）、[步骤 3](./03-checkpoint-artifact-paths.md)（persist_step 支持 artifact_paths）
> 决策依据：ADR-028 决策 3（Q2：Custom→RAW 单发事件，event_type 固定）、决策 5（write_file 完整成功后三动作）、Q3（事件与 artifact_paths 同存 workspace 相对路径）

---

## 目标

在 LoopEngine 主路径（`run_inner` FEEDBACK 循环）检测 `write_file` **完整调用成功**（产物工具标记 + 非错误 + 非挂起），触发三动作（ADR-028 决策 5）：① 立即发**单发**产物 SSE 事件（`Custom { source: "artifact", event_type: "artifact-file-written", payload: { path } }`，复用既有 Custom→RAW 通道，非三段式）；② `delta_messages` 追加一条 assistant artifact 消息（`[{type:"artifact", path}]`，与轮次消息同坐标）；③ 收集 workspace 相对路径到本轮 `delta_artifacts`，随 StepEnd checkpoint 追加 `conversations.artifact_paths`（步骤 3 的写入口）。同时覆盖 `consume_and_replay` 的 Replay 分支（挂起恢复重放 write_file 时行为一致）。

---

## 模块结构

```
src/agent/
└── loop_engine.rs    ← FEEDBACK 循环（当前 L941~L973）扩展 + register_written_artifact 辅助方法
```

---

## 核心定义

### 1. 三动作检测与执行（run_inner FEEDBACK 循环扩展）

```rust
// ── FEEDBACK ── 工具结果注入上下文（现状 L941~L973，扩展产物登记）
for result in &tool_results {
    // 工具名按 tool_use_id 从本轮调用清单关联（ToolResult 不携带名称）
    let tool_name = response.tool_calls.iter()
        .find(|c| c.id == result.tool_use_id)
        .map(|c| c.name.as_str())
        .unwrap_or("tool");

    let truncated = self.output_truncator.truncate(tool_name, &result.content, &session.workspace);
    self.emit_event(AgentStreamEvent::ToolResult { ... }).await;   // 既有 P2-02 事件不变

    let msg = Message::tool_result_with_content(&result.tool_use_id, truncated.text, result.is_error)
        .with_coord(batch as i32, turn as i32);
    delta_messages.push((msg.clone(), Some(batch as i32), Some(turn as i32)));
    session.append(msg);

    // ── ADR-028：write_file 完整成功 → 产物三动作 ──
    // 完整成功判定：工具声明 produces_artifact() && !is_error && !suspended
    // （suspended 结果在挂起检测分支提前 return，此处防御性再查一次）
    let is_artifact_producer = self.registry.get(tool_name)
        .map(|t| t.produces_artifact())
        .unwrap_or(false);
    if is_artifact_producer && !result.is_error && !result.suspended {
        let call = response.tool_calls.iter()
            .find(|c| c.id == result.tool_use_id);
        let path_arg = call.and_then(|c| c.args.get("path")).and_then(|v| v.as_str());
        if let Some(path) = path_arg {
            // 相对路径推导（shared::schema::artifact::workspace_relative_path）
            if let Some(rel) = crate::shared::schema::artifact::workspace_relative_path(&session.workspace, path) {
                self.register_written_artifact(session, &rel, batch, turn, &mut delta_messages, &mut delta_artifacts)
                    .await;
            } else {
                tracing::warn!(path, "write_file 产物路径无法归一为 workspace 相对路径，跳过产物登记");
            }
        }
    }
}
```

### 2. 三动作辅助方法（LoopEngine impl 内）

```rust
/// write_file 完整成功后的产物三动作（ADR-028 决策 5）
///
/// ① 立即发单发产物事件：Custom { source: "artifact", event_type: "artifact-file-written",
///    payload: { path } }——经既有 Custom→RAW 翻译为
///    RAW { event: { type: "artifact-file-written", path }, source: "artifact" }
///    （事件即时发送，不依赖 DB 事务）
/// ② delta_messages 追加 assistant artifact 消息（与轮次同坐标 batch/turn）
/// ③ delta_artifacts 收集路径（随本步 StepEnd checkpoint 追加 conversations.artifact_paths）
async fn register_written_artifact(
    &self,
    session: &Session,
    rel_path: &str,
    batch: usize,
    turn: usize,
    delta_messages: &mut Vec<(Message, Option<i32>, Option<i32>)>,
    delta_artifacts: &mut Vec<String>,
) {
    // ① 事件（即时）：self.emit_event(AgentStreamEvent::Custom { ... }).await
    // ② 消息：Message::assistant_artifact(rel_path).with_coord(batch as i32, turn as i32)
    //    delta_messages.push(...); session.append(msg)
    // ③ 收集：delta_artifacts.push(rel_path.to_string())
    { ... }
}
```

### 3. 本轮 delta_artifacts 生命周期（run_inner 循环内）

```rust
loop {
    // 每轮 StepEnd 前组装本轮产物路径集合（与 delta_messages 同生命周期，随 checkpoint 清空）
    let mut delta_artifacts: Vec<String> = Vec::new();
    // ... REASON / DISPATCH / FEEDBACK（三动作收集进 delta_artifacts）...
    // 各 StepEnd persist_step 调用点补第三参：
    self.persist_step(session, delta_messages, delta_execs, delta_artifacts, "running", None).await?;
}
```

### 4. replay 路径（consume_and_replay 的 Replay 分支，现状 L660~L674）

```rust
Some(ResumePlan::Replay) => {
    // 以原参数重新执行挂起工具（经 Hook 拦截 + 审计记录）
    let tool_call = ToolCall { id: call.tool_use_id.clone(), name: call.tool_name.clone(), args: call.args.clone() };
    let (results, mut exec_recs) = self.dispatch_tools(&[tool_call], &ctx, batch, turn as usize).await?;
    if let Some(result) = results.into_iter().next() {
        // 既有：tool_result 消息 + 审计
        // ADR-028 扩展：result 完整成功且工具 produces_artifact() → 复用 register_written_artifact
        //   （需要传入该分支的 messages/artifact_paths 收集 vec，事件同样即时发）
        { ... }
    }
}
```

---

## 调用关系

```
run_inner FEEDBACK 循环（write_file 结果）
   │
   ├─ registry.get(tool_name).produces_artifact()  ← 工具自我声明（步骤 1）
   ├─ workspace_relative_path(&session.workspace, args["path"])  ← shared 路径工具
   │
   └─ register_written_artifact(...)
         ├─① emit_event(Custom { source:"artifact", event_type:"artifact-file-written", payload:{path} })
         │       └─ stream_sink on_event → AguiEvent::Raw { event:{type,path}, source } → redis → SSE
         ├─② Message::assistant_artifact(path).with_coord(batch, turn) → delta_messages + session.append
         └─③ delta_artifacts.push(path)
               └─ persist_step(..., delta_artifacts, ...) → checkpoint → conversations.artifact_paths 追加
```

事件时序（对前端）：
```
TOOL_CALL_END（write_file）
TOOL_CALL_RESULT（"写入成功：data.json（N 字节）"）
RAW { type:"artifact-file-written", path:"data.json", source:"artifact" }   ← 单发、仅此一次
```

---

## 设计要点

1. **复用既有 Custom→RAW 通道，零新 wire 类型**：`AgentStreamEvent::Custom`（stream.rs）与 `on_event` 的 Custom→RAW 翻译（stream_sink.rs L221~L233）是 ADR-013 时期建好的通用通道，直接复用——`stream_sink.rs` / `agui.rs` **零改动**（符合 `coding-rule.md` §13：新事件不是新 wire 类型，只是 RAW 通道内固定 `event_type` 约定）。与旧三段式产物事件（ArtifactSink 按 DSL `event_prefix` 生成 `{artifactId, delta}` 载荷的 start/content/end）在 `event_type` 与载荷上天然区分，前端按 `source + event_type` 路由（ADR-028 决策 3/理由 4）。

2. **「完整调用成功」判定三条件**：`produces_artifact() && !is_error && !suspended`——`is_error` 拦截写失败（磁盘/类型不支持/越界，工具返回 error 结果不登记）；`suspended` 防御性拦截（挂起结果本就在挂起检测分支提前 return，不会进 FEEDBACK，但保留判定保证未来改动不破坏语义——挂起 = 写未发生，不得登记）。

3. **三动作的时序与边界**：事件在 FEEDBACK 循环内即时发（不依赖事务、不依赖 checkpoint 成败）；artifact 消息与 tool_result 消息同坐标 `(batch, turn)`、按 push 顺序排列（tool_result → artifact），`load_recent_messages` 恢复时同坐标内顺序不乱；`delta_artifacts` 随本轮 StepEnd checkpoint 一次性提交——多次 write_file 同一轮内各自登记，路径顺序 = 执行顺序。

4. **路径推导收敛到 `workspace_relative_path`**：相对路径原样存储（与工具参数一致，如 `data.json` / `sub/report.html`）；workspace 内绝对路径 strip 前缀；无法归一（如越界路径——工具层已拒绝，理论上不会到达）仅 warn 不登记。存相对路径是 ADR-028 Q3 决策：不绑定 URL 前缀、双处（事件 + artifact_paths）一致、前端拼 media URL。

5. **replay 路径同步覆盖**：挂起恢复 Replay 分支重放 write_file 时同样执行三动作——文件确实被重新完整写入，产物登记语义一致；复用 `register_written_artifact` 避免两套逻辑。`UseResult` / `Cancel` 分支不执行工具、不写文件，不登记（天然正确）。

6. **artifact 消息不进 LLM 上下文**：本步骤写入 session.history 的 artifact 消息由步骤 1 的 `convert_blocks_to_parts` 过滤兜底（同 run 下一轮推理）与 `model_to_message` 过滤（跨 run 恢复）——loop_engine 无需感知过滤细节。

7. **`delta_artifacts` 与 `delta_messages` 同生命周期**：都在 run_inner 每轮循环内新建、StepEnd 消费后随循环迭代丢弃——保证每个 checkpoint 只追加本轮新增路径，最终状态 checkpoint（`run()` / `resume_loop()` 末尾）补空 vec 不重复追加（对齐步骤 3 设计要点 4）。

8. **⚠️ 挂起批次边界（待用户确认，review 发现）**：三动作检测位于 FEEDBACK 循环（L941~L973），但挂起检测分支在它之前（L920~L939）——同一轮 `write_file` 成功 + 其他工具挂起（如 `ask_user`）时，循环在挂起分支**提前 return**，FEEDBACK 整体跳过：文件已完整写入，但三动作（事件 / artifact 消息 / artifact_paths）均不触发；且恢复时 `write_file` 不会被重放（挂起清单只含 suspended 结果，`consume_and_replay` 仅 Replay/UseResult/Cancel 挂起调用），产物**永久漏登记**——与需求「write_file 被完整调用成功 → 三动作」存在缺口。已向用户提问，两种处理：
   - **A（推荐）**：挂起分支 return 前，对 `tool_results` 中「produces_artifact && !is_error && !suspended」的结果先行补执行三动作（复用 `register_written_artifact`；事件即时发；artifact 消息与 paths 随 waiting checkpoint 落库——注意该轮 tool_result 消息按既有 HITL 语义不注入，artifact 消息与 tool_result 在历史中不对称）；
   - **B**：接受该边界（一期极简，频率极低；恢复后 LLM 重新写文件才登记），在步骤 8 契约文档中显式注明。
