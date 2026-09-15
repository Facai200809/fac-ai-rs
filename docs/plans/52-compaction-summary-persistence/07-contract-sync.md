# 步骤 07：行为契约与架构同步

> 文件：`spec/database-contract.md`、`spec/agent-contract.md`、`ARCHITECTURE.md`、`decisions/README.md`(如需)
> 依赖：[01](./01-migration-and-entity.md) — [06](./06-session-restore.md)

---

## 目标

将新表、checkpoint 载荷、恢复语义登入行为契约，供 selfcheck 确定性校验与后续 review 对齐。

## 契约变更清单

### `spec/database-contract.md`

§4 表清单追加一行（对齐现有表格结构）：

| 表名 | 归属 | 关键字段说明 |
|------|------|-------------|
| `chat_compaction_summaries` | 多租户 | `conversation_id`, `batch`（压缩点批次）, `turn`（压缩点轮次）, `summary`（摘要文本）—— 每 (conversation,batch,turn) 一条，多轮压缩留档 |

索引清单追加：

| 表 | 索引列 |
|----|--------|
| `chat_compaction_summaries` | `conversation_id` |
| `chat_compaction_summaries` | `conversation_id`, `batch`, `turn`（唯一，防重复留档） |

> 若项目对"表清单去重"有确定性校验（selfcheck 表名登记），一并确认幂等登记。

### `spec/agent-contract.md`

- **checkpoint 载荷**：StepEnd checkpoint 单事务内新增第 6 种写入 `chat_compaction_summaries`（压缩当轮）。
- **恢复语义**：恢复从"DB 全量"改为"最后一条摘要 + 摘要点（batch,turn）之后的完整轮次真实消息"；`session.compaction_summary` 在恢复时置为最后一条摘要，不再清空。无摘要会话保持全量恢复。
- **压缩语义**：`compact_history` 会把上一次摘要（`prior_summary`）纳入下一次压缩输入，保证多轮压缩连续性（ADR-052 决策 4）。

### `ARCHITECTURE.md`

- 依赖方向不变（`agent → shared`），`shared/models` 新增实体不新增跨层路径。核对无越界则无需改动；若确需声明新表归属，在共享层模型职责段落补一句。
- 运行自检命令确认无反向依赖。

## 调用关系

```
实现步(01-06) → 契约文档(本步) → facai-selfcheck / facai-contract 校验对齐
```

## 设计要点

1. 契约先行登记、实现后 selfcheck 校验：database-contract 表/索引登记是 selfcheck 确定性修补的目标，避免新增表漏登记导致校验失败。
2. agent-contract 明确 checkpoint 载荷边界：摘要写入**必须**随 checkpoint 唯一写入口，语义写入契约防止将来散落直调。
3. 恢复语义是本决策的核心行为，必须入 agent-contract，供 review 与未来恢复类改造对照。