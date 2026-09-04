# ADR-037：产物事件与 message 解耦 write_file，改为 batch 末 workspace walker 统一派发

> **状态**：Accepted
> **日期**：2026-09-04
> **取代**：无（对 [ADR-034](./034-artifact-path-dedup-edit-file.md) 决策 1「产物工具触发登记」与 [ADR-028](./028-artifact-file-transmission.md) 决策 5「即时登记时点」做增量修订，非方向性推翻）
> **关联决策**：[ADR-028](./028-artifact-file-transmission.md)（产物三动作 / artifact 消息 / artifacts 索引）、[ADR-034](./034-artifact-path-dedup-edit-file.md)（按 path 去重/覆盖 + artifact-updated 事件）、[ADR-022](./022-file-tools-rename-write-whitelist.md)（文件工具白名单）

***

## 背景与问题

- **产物登记绑定 `write_file` / `edit_file` 工具过于刚性**：当前（ADR-028/034）产物事件与 artifact message 由工具**内部在调用成功时即时登记**（共 `produces_artifact()` 声明）。但产物未必都由 `write_file` / `edit_file` 产生——脚本工具（`run_skill_script`）、MCP 工具、A2A agent 或钩子落盘的任意文件同样可能是产物，却被当前机制遗漏，导致事件与消息缺失，"不是 write_file 产生的产物就很被动"。

- **登记点与产物落盘点分离，语义脆弱**：即时登记依赖"工具成功 → 我登记"的假设，工具成功但 DB/事件失败、或工具未声明 `produces_artifact()` 就漏登记；且会话恢复、挂起 replay 等路径都需要额外补登记逻辑，徒增分支。

## 决策

1. **移除工具侧产物登记**：Tool trait 删除 `produces_artifact()` 声明；`write_file` / `edit_file` 内部不再做事件/消息/索引登记。

2. **新增 batch 末 workspace walker**：LoopEngine **每批 batch 结束时**（持久化模式）执行一次工作目录递归扫描：

   - **扫描范围**：`session.workspace` 全量递归，**排除 `.agents` 子目录**；文件按 `is_allowed_artifact_extension` 白名单过滤（与 `read_file`/`write_file`/gateway media 同源，`shared/schema/artifact.rs`）。

   - **比对基线**：从 `conversations.artifacts` 反序列化（`load_artifacts`）为当前已登记列表；按 `path` 精确匹配、`size` 变化判定：

     - `path` 未登记 → **新增**（`artifact-file-written` 事件 + 一条 `type=artifact` message + 索引全量覆盖）；
     - `path` 已登记且 `size` 变化 → **更新**（`artifact-updated` 事件 + 一条 artifact message + 索引全量覆盖）——修订 ADR-034 决策 1「覆盖登记不新增消息」；
     - 其余 → 无变更，跳过。

   - **落盘**：产物消息 INSERT + `conversations.artifacts` 全量覆盖经 `store::persist_artifact_batch` **单事务**原子提交，与 StepEnd checkpoint **相互独立、互不干扰**（产物不再进 `CheckpointDelta`）。

3. **walker 只看磁盘实际结果**：只要工具/脚本真实落盘且扩展名合法，无论来自哪个工具都被捕捉；工具失败但未落盘则自然不会被扫描。事件与消息的坐标统一取当前 `(batch, turn)`。

### 备选方案对比

| 备选方案 | 优点 | 缺点 | 结论 |
|---------|------|------|------|
| A. batch 末 workspace walker 统一扫描派发 | 覆盖任意来源的落盘产物；登记点收敛到一处；无 `produces_artifact()` 声明负担 | batch 末新增一次目录扫描（I/O 成本通常可忽略） | **采纳** |
| B. 保持工具即时登记 + 各工具自行接入 | 事件时点最实时 | 每新增一种落盘途径都要另写登记逻辑，遗漏风险高，与"统一的产物通道"诉求相悖 | 放弃 |
| C. 即时登记 + walker 兜底双轨 | 覆盖面广 | 双写易冲突、重复派发判断复杂，维护成本高 | 放弃 |

## 理由

1. **统一扫描使产物通道与"落盘来源"彻底解耦**：walker 只看磁盘真实文件，`write_file`、`edit_file`、`run_skill_script`、MCP、A2A 乃至任意钩子落盘的产物一视同仁，消除"非 write_file 产物被漏登记"的被动局面。

2. **删除 `produces_artifact()` 收敛登记面**：工具只需负责正常读写，产物检测职责从"每个工具各自声明"集中到"walker 一处比对"，减少工具间不一致与历史数据兼容负担。

3. **`size` 变化作为更新判据简单可靠**：无需维护内容指纹，文件被改写后大小变化即可触发 `artifact-updated`，与 ADR-034 的覆盖语义天然衔接；`conversations.artifacts` 全量覆盖自然满足按 `path` 去重、无并发丢失更新。

4. **与 checkpoint 解耦降低单事务复杂度和回归风险**：产物是低频批量变更，独立于每轮 checkpoint 的事务边界，互不阻塞、语义更清晰。

## 正面后果

- 产物事件与 message 覆盖任意落盘来源，彻底解决"非 write_file 产物被动"问题。

- 工具层回归简洁（无产物登记逻辑、无 `produces_artifact()`），新增落盘途径无需改产物通道。

- batch 末统一比对 + 全量覆盖落盘，天然按 `path` 去重，规避并发丢失更新，符合 §10.1 唯一写入口红线。

## 负面后果与缓解

- **事件与 message 相对工具执行有 batch 粒度延迟**（batch 末统一派发，而非工具完成即时）。

  - 缓解：单 batch 内产物感知晚于落盘一个坐标单元，对前端展示/回放影响可控；如需实时可在后续以"拆更细粒度扫描"演进。

- **新增一次 batch 末目录扫描 I/O**。

  - 缓解：仅持久化模式执行；目录遍历通常远小于一轮 LLM 调用成本，无感知。

- **更新也派发 artifact message**（修订 ADR-034「覆盖登记不新增消息」）。

  - 缓解：为前端回放留痕、提供每文件更新轨迹；以 `conversations.artifacts`（最新）作为列表权威，消息仅作展示。

- **对 ADR-034 决策 1 / ADR-028 决策 5 做了登记时点修订**。

  - 缓解：仅变更"何时/由谁登记"，事件类型、payload、消息、索引字段语义均不变；ADR-034 修订记录标明被本决策承接。

***

## 修订记录

| 日期         | 变更摘要                                                                                                 |
| ---------- | ---------------------------------------------------------------------------------------------------- |
| 2026-09-04 | 初次建档：工具栏移除 `produces_artifact()`，产物登记改由 batch 末 workspace walker 统一扫描比对派发；更新也派发 artifact message；产物与 checkpoint 解耦 |