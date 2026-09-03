# 计划 25：产物路径去重与 edit_file 编辑工具

> 依据 [ADR-034](../../../decisions/034-artifact-path-dedup-edit-file.md)（产物路径去重/覆盖 + `artifact-updated` 事件 + `edit_file`），并修订 [ADR-028](../../../decisions/028-artifact-file-transmission.md) 决策 5 的覆盖写登记语义。

## 目标

让同一 workspace 文件被 `write_file` / `edit_file` 多次写入时，`conversations.artifacts` 产物索引与会话 messages 内**不出现重名产物**；前端对"覆盖更新已存在产物"收到 `artifact-updated` 事件（而非 `artifact-file-written`），避免渲染多个产物卡片；新增 `edit_file` 工具提供按行区间与查找替换的精准编辑。

验证命令：

```bash
cargo test --lib artifact_path_dedup   # 产物去重/覆盖登记单元测试
cargo test --lib edit_file             # edit_file 工具单元测试
cargo build                            # 全量编译
bash .agents/skills/facai-selfcheck/scripts/selfcheck.sh --fast
```

## 架构总览

```
docs/plans/25-artifact-dedup-edit-file/
├── README.md                     ← 总览（本文件）
├── 01-artifact-event-const.md    ← 步骤1：产物事件常量
├── 02-overwrite-dedup-register.md← 步骤2：覆盖登记去重（loop_engine）
├── 03-artifact-index-upsert.md   ← 步骤3：产物索引按 path 去重（store）
├── 04-edit-file-tool.md          ← 步骤4：edit_file 工具
└── 05-contract-tests-verify.md   ← 步骤5：契约同步 + 测试 + 验证
```

涉及源码：

```
src/shared/schema/artifact.rs     ← 新增 artifact-updated 事件常量（步骤1）
src/agent/store.rs                ← 新增 load_artifact_paths()；artifacts 按 path 去重（步骤2/3）
src/agent/loop_engine.rs          ← artifact_seen 集合 + register_written_artifact 覆盖判定（步骤2/3）
src/agent/tool/builtin/data.rs    ← 新增 EditFileTool（步骤4）
src/agent/tool/builtin/mod.rs     ← 注册 edit_file（步骤4）
spec/agent-contract.md            ← 产物三动作→按 path 去重 + artifact-updated 事件（步骤5）
spec/database-contract.md         ← conversations.artifacts 改为按 path 去重（步骤5）
src/test/unit/loop_engine.rs      ← 覆盖登记去重用例（步骤5）
src/test/unit/builtin_tools.rs    ← edit_file 用例（步骤5）
```

## 步骤索引

| 步骤 | 文件 | 内容摘要 | 依赖 |
|------|------|---------|------|
| 1 | `01-artifact-event-const.md` | artifact.rs 新增 `ARTIFACT_EVENT_UPDATED_TYPE` 常量 | 无 |
| 2 | `02-overwrite-dedup-register.md` | LoopEngine 维护 `artifact_seen`，覆盖登记发 `artifact-updated` 不新增消息 | 1 |
| 3 | `03-artifact-index-upsert.md` | 产物落库改为按 `path` 去重/覆盖 + `store.load_artifact_paths()` | 2 |
| 4 | `04-edit-file-tool.md` | 新增 `edit_file` 工具（行区间 + 查找替换）并注册 | 2 |
| 5 | `05-contract-tests-verify.md` | 契约同步（agent/database）+ 单元测试 + 编译自检 | 全部 |

## 依赖关系

```
步骤1 ──► 步骤2 ──► 步骤3
                 └──► 步骤4 ──► 步骤5
```

- 步骤 2 与步骤 3 强耦合（同一字段 `artifact_seen` 与去重判定），顺序串行。
- 步骤 4 依赖步骤 2 的覆盖登记语义（`edit_file` 产物走同一去重），可与步骤 3 并行。
- 步骤 5 收敛全部改动（契约 + 测试 + 验证）。

## 约定

- 依赖方向：`agent → shared`，`use crate::` 只能向下（coding-rule §1）。
- `LoopEngine` 不硬编码工具名，产物身份按 `Tool::produces_artifact()` 判定（plan 20 既有约定）。
- 产物事件走 Custom→RAW 通道，`event_type` 常量集中放 `shared/schema/artifact.rs`，不涉 `agui.rs`（ADR-028 决策 3 / coding-rule §13）。
- 全部写入口仍经 `ConversationContext::checkpoint()` 唯一事务（coding-rule §10.1）。
- 注释 / 文档语言中文。
- 新工具注册前必须确认是否与既有工具重名（registry `register` 会 warn 覆盖）。