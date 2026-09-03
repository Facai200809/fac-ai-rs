# ADR-034：产物路径去重与 edit\_file 编辑工具

> **状态**：Accepted
> **日期**：2026-09-02
> **取代**：无（对 [ADR-028](./028-artifact-file-transmission.md) 决策 5「覆盖写登记语义」与「路径双处登记不去重」做增量修订，非方向性推翻）
> **关联决策**：[ADR-028](./028-artifact-file-transmission.md)（产物三动作 / artifact 消息 / artifacts 索引）、[ADR-012](./012-ag-ui-protocol-compliance.md)（RAW 通道承载自定义事件）、[ADR-022](./022-file-tools-rename-write-whitelist.md)（文件工具白名单）

***

## 背景与问题

- **同一路径重复写入产生重名产物**：实测 conversation `7500725901387239431`（"网页贪吃蛇实现指南"）中，LLM 对 `tetris.html` 先写初稿（16411B）、后重写修复（16232B）——这是正常的迭代业务场景。但产物登记遵循 ADR-028 决策 5「每次完整成功都登记 + 顺序追加不去重」，导致：

  - `messages` 表出现**两条重名** `type=artifact` 消息（`tetris.html` × 2）；

  - `conversations.artifacts` jsonb 累积两条同 `path` 记录；

  - 前端对每次 `artifact-file-written` 事件渲染一张产物卡片，收到两条同源事件时渲染出**多个重名产物**，与"最终只有一个产物"的用户预期不符。

- **工具链缺失按内容的编辑能力**：当前只能 `write_file` 整文件覆盖（需重发完整内容），缺少"按行区间替换"与"old→new 查找替换"这类精准编辑工具，LLM 修改单个片段只能整体重写，代价高且易引入无关改动。

## 决策

1. **产物登记按 path 去重 / 覆盖（修订 ADR-028 决策 5 覆盖写语义）**：LoopEngine 维护会话级"已登记产物路径"集合，判定某 path 是**首次登记**还是**覆盖登记**：

   - 首次登记（此前未登记该 path）→ 维持 ADR-028 三动作：发 `artifact-file-written` 事件 + 新增一条 `type=artifact` 消息 + 追加产物索引；

   - 覆盖登记（已登记过该 path，再次 `write_file` / `edit_file`）→ **不新增** artifact 消息，仅发 `artifact-updated` 事件 + 更新会话产物索引（取最新 `size`）。
2. **产物索引改为按 path 去重（修订 ADR-028 决策 5「不去重」）**：`conversations.artifacts` 合并语义由"顺序追加不去重"改为"按 `path` 覆盖"——同 `path` 只保留最新 `{path, suffix, size}`，保证产物列表对该会话始终唯一。
3. **新增 RAW 事件类型** **`artifact-updated`**：`source: "artifact"`、`event_type: "artifact-updated"`、payload `{ path, suffix, size }`（与 `artifact-file-written` 同构）。当前端收到覆盖登记事件时**不新增产物卡片、按 path 更新**，从事件侧避免"渲染多个产物"。事件常量集中定义于 `shared/schema/artifact.rs`（同 ADR-028 决策 3，走 Custom→RAW 通道，不涉 AG-UI wire 类型）。
4. **新增** **`edit_file`** **工具**：对 workspace 白名单文件（md/json/html/ts/tsx/svg）做精准编辑，支持两种互斥模式：

   - **行区间替换**：`start_line`/`end_line`（1-based 含）之间的行替换为 `new`（`new` 可为多行或空串=删行）；

   - **查找替换**：`old` → `new`，`old` 必须命中否则报错（防误改），`replace_all` 控制替换全部/仅首个。

   - 工具声明 `produces_artifact() = true`，完整成功复用产物登记（decision 1）——写入已登记产物路径时走 `artifact-updated` 覆盖语义，否则按首次登记处理。

### 备选方案对比

| 备选方案                                                 | 优点                                         | 缺点                                   | 结论     |
| ---------------------------------------------------- | ------------------------------------------ | ------------------------------------ | ------ |
| A. 后端按 path 去重 + `artifact-updated` 事件 + `edit_file` | 产物列表与 messages 天然唯一；事件语义区分"新建/更新"；编辑工具一次到位 | 改动横跨登记/落库/事件/新工具四处                   | **采纳** |
| B. 仅产物索引去重，事件与消息保持现状                                 | 改动最小                                       | messages 仍重名；前端仍会按事件渲染多个产物卡片（用户明确反对） | 放弃     |
| C. 后端不动，仅前端按 path 去重                                 | 零后端改动                                      | 数据层重名残留；每个事件都触发渲染再覆盖，体验差；无法满足"消息不重名" | 放弃     |
| D. 覆盖登记时删除历史 artifact 消息                             | messages 无重名                               | 破坏历史留痕/审计；`checkpoint` 单写事务内删除逻辑复杂   | 放弃     |

## 理由

1. **产物列表应代表"会话当前的产物"，天然按 path 唯一**：一次重写不改变"产物仍是该文件"，多次登记只会引入噪声；按 path 覆盖在语义上最贴合用户预期，也避免前端状态扩散。
2. **事件类型区分"新建/更新"是消费端正确渲染的前提**：持续复用 `artifact-file-written` 会让前端无法区分建新产物还是更新既有产物，必然重复渲染；新增 `artifact-updated` 让事件语义对齐产物生命周期。
3. **不新增 artifact 消息 vs 删除历史消息**：消息表保留审计留痕资产，覆盖登记"不新增"比"删旧"更克制、更符合 `checkpoint` 单写事务红线（避免事务内删除与唯一索引冲突，见对比表 D）。
4. **`edit_file`** **按"读全量→精准改→写回"实现**：复用 `write_file` 的路径校验、白名单与产物登记链路，不另起一套产物机制；`produces_artifact()` 声明使编辑产物自动走覆盖语义，零新增登记逻辑。
5. **`old`** **必须命中才替换**：避免查找替换在内容漂移时静默改错文件，`replace_all` 显式表达"全量替换"意图，降低误改风险。

## 正面后果

- 产物列表 / messages 对同一文件不再出现重名产物，前端渲染产物卡片数量与真实产物唯一性一致。

- 事件语义清晰：`artifact-file-written`（新建）与 `artifact-updated`（更新）分别驱动前端"新增/更新"动作。

- `edit_file` 提供精准编辑能力，LLM 改单片段无需整文件重写，工具链更完整。

- 覆盖登记走 `checkpoint` 同事务，不破坏 §10.1 唯一写入口红线。

## 负面后果与缓解

- **`artifact-updated`** **为前端新增事件类型**，需前端识别并按 path 更新。

  - 缓解：payload 与 `artifact-file-written` 完全同构，前端仅需按 `event_type` 分支处理；RAW 通道收发不变（ADR-012）。

- **覆盖登记不更新历史 artifact 消息的** **`size`**（消息层保留首次登记瞬时值，产物索引才更新为最新）。

  - 缓解：产物列表以 `conversations.artifacts`（最新 size）为准，消息仅作展示/回放；语义差异在文档中显式说明。

- **`edit_file`** **增加一个可写工具面**（越界/白名单面）。

  - 缓解：与 `write_file` 共用 `resolve_workspace_path` / `is_allowed_artifact_extension` 校验，面不扩大。

- **对 ADR-028 决策 5 做了语义修订**（覆盖写登记行为变化）。

  - 缓解：仅在"已登记 path 再次登记"分支变更；首次登记语义不变；ADR-028 修订记录标明被本决策承接。

***

## 修订记录

| 日期         | 变更摘要                                                                                                 |
| ---------- | ---------------------------------------------------------------------------------------------------- |
| 2026-09-02 | 初次建档：产物按 path 去重/覆盖 + 新增 `artifact-updated` RAW 事件 + 新增 `edit_file` 工具；修订 ADR-028 决策 5 覆盖写登记语义与"不去重" |

