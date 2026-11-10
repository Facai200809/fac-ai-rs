# 03 LoopEngine 写入点接线

## 写入点（`src/agent/loop_engine.rs`，均在 `if let Some(ref store) = self.store` 分支内，失败 warn 不阻断）

1. **REASON 前**（`context_builder.apply` 与 hooks 之后、`chat_stream_cancellable` 之前）：
   - 从 `req.history` 提取 System 消息全文 → `system_prompt` 条目（role=system）。
   - 非 System 消息折叠为坐标数组 `[{role, batch, turn}]`（None 坐标记 null）→ `request_messages` 条目（role=user，作为"请求方"占位）。
   - `seq`：system_prompt=0、request_messages=1。
2. **响应后**（`run_after_inference` 之后、usage 记录附近）：
   - `reasoning` 非空 → 条目（role=assistant，model_name=Some(response.model)）。
   - `text` 非空 → 条目（同上）。
   - 每个 tool_call → 条目 `{id, name, args}`（role=assistant）。
   - `seq` 接请求侧继续递增（2, 3, 4…）。
3. **FEEDBACK**（工具结果注入循环内）：每个 result → `tool_result` 条目 `{tool_use_id, content, is_error}`（role=tool），seq 继续递增。挂起（suspended）路径不写 tool_result（结果未成立，与部分工具调用丢弃语义一致）。
4. **LLM 失败兜底**（`Err(e)` 分支）：`error` 条目 `{error: reason}`（role=assistant，model_name=None）。

## 约束

- 不改动 checkpoint 唯一写入口；本表为旁路观测直写（store 方法族内聚，LoopEngine 不拼 SQL）。
- 取消路径：已收口的部分响应照常走写入点 2（reasoning/text 有值才写）。
