# 步骤 5：契约同步 + 测试 + 验证

> 文件：`spec/agent-contract.md`、`spec/database-contract.md`、`src/test/unit/loop_engine.rs`、`src/test/unit/builtin_tools.rs`
> 依赖：[步骤 1](../01-artifact-event-const.md) ~ [步骤 4](./04-edit-file-tool.md)

---

## 目标

同步行为契约（产物三动作改为按 path 去重 + `artifact-updated` 事件 + `edit_file` 工具登记），补充单元测试覆盖覆盖登记去重与 `edit_file`，最后编译 + selfcheck 闭环。

## 模块结构

```
spec/
├── agent-contract.md    ← 更新「write_file 产物三动作（ADR-028）」→「产物登记（ADR-028+034）」
└── database-contract.md ← 更新 conversations.artifacts 合并语义
src/test/unit/
├── loop_engine.rs       ← 覆盖登记去重用例
└── builtin_tools.rs     ← edit_file 工具用例
```

## 契约更新点

### spec/agent-contract.md（ADR-034 语义）

- 原「artifacts 追加（顺序不去重）」→ 改为「**按 path 去重/覆盖**：同 path 只保留最新 `{path,suffix,size}`」。
- 原「每次 write_file 完整成功都执行三动作发 `artifact-file-written`」→ 拆分为：
  - **首次登记**该 path：发 `artifact-file-written` + 新增 artifact 消息 + 索引；
  - **覆盖登记**已登记 path：发 `artifact-updated`（payload 同构 {path,suffix,size}，不新增消息）+ 索引覆盖。
- 新增 `edit_file` 工具行：声明 `produces_artifact()`，列两种模式与产物登记归属。
- 事件系统（§产物事件 / event_type 清单）追加 `artifact-updated`。

### spec/database-contract.md

- `chat_conversations.artifacts` 描述：**顺序追加不去重**（原）→ **按 path 去重/覆盖**（ADR-034），同 path 保留最新 size；"无需索引"结论不变。

## 单元测试用例

### loop_engine.rs（产物覆盖登记去重）

1. 同一 run 内两次 `write_file` 同一 path → 仅首条发 `artifact-file-written` + 产生 1 条 artifact 消息；第二次发 `artifact-updated`，消息总数不增加；`delta_artifacts` 中该 path 为最新 size。
2. 覆盖登记时 `delta_messages` 不含第二条 artifact 消息（断言语义：同 path 不重名）。
3. 首次登记事件类型为 `artifact-file-written`，覆盖登记事件类型为 `artifact-updated`（断言事件 payload `event_type`）。
4. 已有既有桩 `StatefulTool`（produces_artifact=true、name="write_file"）覆盖以上；必要时新增"会话预置 artifacts"桩验证集合初始化（from `load_artifact_paths`）。

### builtin_tools.rs（edit_file）

5. 行区间替换：把第 2..3 行替换为多行内容 → 断言文件内容与字节数变化。
6. 行区间删行：`new=""` → 指定行被删除。
7. 查找替换单处：`old` 命中，仅替换第一处。
8. 查找替换全量：`replace_all=true` → 替换所有匹配。
9. 边界：`old` 未命中 → 返回 error；行号越界（start<1 / end>行数 / start>end）→ 返回 error；缺路径 → error。
10. 白名单：非白名单扩展名（如 `.txt`）→ error（与 write_file 一致）。

> 测试文件遵循 test-rule.md 归口（`src/test/`）；集成用例登记在 `integration/mod.rs` 不适用（本改动为单元级），仅需保证 `src/test/unit/mod.rs` 已包含用到的模块（`builtin_tools` 已存在）。

## 验证命令

```bash
cargo test --lib artifact_path_dedup
cargo test --lib edit_file
cargo build
bash .agents/skills/facai-selfcheck/scripts/selfcheck.sh --fast
```

## 设计要点

1. **契约与实现同源**：spec 描述与 `artifact.rs` 常量、`loop_engine/store` 行为一一对应，`selfcheck` 的契约自动修补可兜底确定性缺失。
2. **测试聚焦行为而非实现细节**：断言事件 `event_type` 与 messages 数量（不重名），不耦合内部集合实现。
3. **历史脏数据不做主动清理**：新写入不再累积；既有重复条目前端按 path 去重展示（如仍有，属一次性数据修复，不在本计划）。