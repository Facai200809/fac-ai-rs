# ADR-044：拆分「写入白名单」与「产物展示白名单」

> **状态**：Accepted
> **日期**：2026-09-10
> **关联决策**：ADR-028（产物传输 / media 展示）、ADR-037（workspace walker 产物收集）、ADR-043（策略清单集中托管）

---

## 背景与问题

- `shared/policy/artifact.rs` 的 `ALLOWED_ARTIFACT_EXTENSIONS` 与 `is_allowed_artifact_extension`
  是**单一集合**，被四处共用以一处判定：
  - `write_file` / `edit_file` 工具**写入**校验；
  - LoopEngine workspace walker **产物收集**（ADR-037）；
  - gateway `/media` 路由**下载展示**（ADR-028）。
- 痛点：`ts / tsx / js / py / pyc` 是脚本类文件。大模型需要被允许**写入**它们（脚本执行工作流），
  但用户不希望这些脚本作为「产物」**展示**出来。当前单一集合无法表达这一区分——脚本既被写入
  白名单放行，又被 walker 收集成产物、被 `/media` 暴露下载。

## 决策

- 将"允许写入的文件类型"与"作为产物展示给用户的文件类型"拆为**两套口径**：

| 口径 | 判定 | 覆盖范围 |
|------|------|---------|
| 写入白名单 | `is_allowed_artifact_extension`（保持现状，含 `ts/tsx/js/py/pyc`） | `write_file` / `edit_file` 写入校验 |
| 展示白名单 | 新增 `is_allowed_display_artifact_extension`（= 写入白名单 − 脚本类） | workspace walker 产物收集 + `/media` 下载展示 |

- **展示白名单** = 写入白名单 **排除脚本类** `ts / tsx / js / py / pyc`，保留呈现类
  `md json html svg pptx ppt xlsx xls pdf docx doc`。
- **派生式实现**（ADR-043 继续作为唯一事实源）：展示判定 = `is_allowed_artifact_extension(path)` **且**
  非脚本扩展名。不维护第二份独立常量，避免清单漂移。
- 已确认的两处边界：
  1. 展示口径**同时**作用于产物收集 walker 与 `/media` 下载通道——脚本对用户彻底不出现在产物展示/下载中；
  2. 排除**全部**脚本类扩展名 `ts/tsx/js/py/pyc`（与 ADR-043 的 Deno/Python 脚本白名单语义一致）。

### 备选方案对比

| 备选方案 | 优点 | 缺点 | 结论 |
|---------|------|------|------|
| A：展示判定从写入白名单**派生**（写入−脚本） | 单一写入事实源，零漂移；改动收敛于 policy/artifact.rs | 需在判定函数内联脚本排除逻辑 | 采纳 |
| B：维护两份**独立**常量集合 | 语义更直白 | 双清单漂移风险，增加维护面 | 放弃（违背 ADR-043 唯一事实源） |
| C：仅在 walker 层额外过滤脚本、media 不变 | 改动最小 | 脚本仍经 `/media` 暴露下载，不满足"不展示给用户" | 放弃（用户明确 media 亦排除） |

## 理由

1. **单一事实源延续**：沿用 ADR-043 集中托管原则，展示口径从写入白名单派生，"排除脚本类"
   只需一处定义，避免第二份清单漂移。
2. **语义对齐脚本白名单**：排除集合与 ADR-043 的 `DENO_ALLOWED_SCRIPT_EXTENSIONS` +
   `PY_ALLOWED_SCRIPT_EXTENSIONS`（= 可执行脚本全集）一致，边界清晰可审计。
3. **展示闭环**：walker 产物收集与 `/media` 下载同口径，脚本对用户从"产物卡片/事件"到"下载"
   全链路不可见，满足"允许写但不上展示"的诉求。

## 正面后果

- 脚本类文件（ ts/py 等）仍可被大模型写入与执行，工作流不受阻。
- 产物展示面收敛为呈现类文档，用户界面更干净、无脚本噪声。
- 展示口径单一来源，契约与代码同步，后续增删类型只需改 `policy/artifact.rs` 一处。

## 负面后果与缓解

- **代价**：写入口径与展示口径不再相等，需在文档与提示词中说明差异（写入≠展示）。
  - 缓解：`policy/artifact.rs` 模块注释、spec 四份契约（agent/api/auth）、ARCHITECTURE grep 校验同步更新。
- **风险**：若未来用户希望展示某个脚本类类型，需放宽排除集合。
  - 缓解：排除集合集中定义于 `policy/artifact.rs`，调整一处即可。

---

## 修订记录

| 日期 | 变更摘要 |
|------|---------|
| 2026-09-10 | 初次建档：拆分写入白名单与产物展示白名单，脚本类（ts/tsx/js/py/pyc）可写但不上展示 |