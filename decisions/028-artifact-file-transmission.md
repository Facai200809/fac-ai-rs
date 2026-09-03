# ADR-028：产物文件传输（一期极简：media 路径 + artifact_paths + 单发事件）

> **状态**：Accepted
> **日期**：2026-08-16
> **取代**：`Deprecates: 013-artifact-sink`（其三段式 RAW 产物事件机制废弃）
> **被取代**：无
> **关联决策**：[ADR-007](./007-ag-ui-wire-format.md)（AG-UI wire 格式）、[ADR-012](./012-ag-ui-protocol-compliance.md)（协议合规）、[ADR-013](./013-artifact-sink.md)（被本决策废弃的旧产物事件机制）、[ADR-026](./026-chat-send-subscribe-split.md)（断连重订阅 + REST 补齐场景受益方）

---

## 背景与问题

- **产物文件没有接口传输**：`write_file` 写入 workspace 的产物文件（HTML 报告、数据文件、SVG 等）当前不存在任何对外传输通道——前端只能看到 write_file 工具调用的文本结果（"写入成功：xxx"），无法直接访问 / 预览产物文件本身。
- **既有产物事件机制重且不解决本诉求**：ADR-013 的 ArtifactSink 通过"旁路监听工具调用流 + DSL 规则 + 三段式（start/content/end）RAW 事件"把产物**内容**流式推到前端。该机制成本高（JSON 增量解析状态机 + mpsc 旁路 task + DSL 规则库），且只解决"内容流式展示"，不解决"文件按路径 / 链接访问"这一更基础的诉求。
- **触发场景**：一期极简改造——产物文件落盘后即可经 URL 访问；`write_file` 完整调用成功后登记产物（SSE 事件 + 消息 + 会话索引三个动作）；旧的三段式产物事件与旁路**标记废弃（不删）**，停用装配省性能。
- **协议约束**：核验 AG-UI 官方协议（[docs/research/ag-ui-协议说明书.md](../docs/research/ag-ui-协议说明书.md)）——官方**无产物专用事件**，扩展位仅 `RAW` / `CUSTOM` / `META_EVENT`(Draft)；本项目 ADR-007/012 已定 **CUSTOM 不做、META_EVENT 不做、自定义扩展一律走 RAW**。故新产物事件只能在 RAW 通道内以固定 `event_type` 表达。

## 决策

1. **产物文件经 gateway 静态 media 路由暴露（一期极简，Q1 已确认）**：把 workspace 挂一个 media 路径，允许前端经 URL 访问产物文件。确认采用 **gateway 静态媒体路由直读 workspace 文件**（`GET /media/...`，JWT 鉴权 + 会话归属校验 + 路径越界防护，复用工具层路径校验思路）——一期最简、零新增依赖。备选的对象存储（MinIO/S3/OSS）与存储抽象接口暂不引入，二期按需再评估。
2. **conversations 表新增 `artifact_paths text[]` 列**：会话级产物路径索引，默认空数组；每次 `write_file` 完整成功后追加一条。前端刷新 / 断连重订阅（ADR-026）后可凭此恢复产物清单。path 形态统一存 **workspace 相对路径**（如 `data.json`），由前端拼 media URL（Q3 已确认）——不依赖 URL 前缀、可移植；`artifact_paths` 与 SSE 事件共用同一相对路径形态。
3. **新增单发产物 SSE 事件**：文件写完后发**一个**一次性事件，只携带产物路径（不携带内容、非三段式），与旧三段式产物事件在 `event_type` 上区分。事件形态（Q2 已确认）复用既有 `Custom → RAW` 通道：内部 `Custom { source: "artifact", event_type: "artifact-file-written", payload: { path } }` 翻译为 `RAW { source: "artifact", event: { type: "artifact-file-written", path } }`——符合 ADR-007/012（RAW 承载自定义扩展），零新 wire 事件类型；仅在文件写成时发送，payload 只含 path。
4. **旧三段式产物事件与 ArtifactSink 旁路标记废弃（Deprecated，不删除）**：ADR-013 机制停用装配——agent 启动时不再用 ArtifactSink 包装 RedisStreamSink，省掉每次 emit 的旁路 channel send 与状态机解析开销（"扣性能"诉求）；`artifact_processor.rs` / `artifact_sink.rs` / `agent_artifact_rules` 表等代码与数据**保留不删**，仅标记废弃，未来可回退。
5. **`write_file` 完整成功后三个动作**：① 发第 3 条所述单发产物 SSE 事件（即时发送）；② messages 表插入 `role: assistant, content: [{ "type": "artifact", "path": "xxxxxx" }]`（`ContentBlock` 新增 `Artifact` 变体）；③ conversations.artifact_paths 追加一条路径。DB 写入时机（Q4 已确认）随 **StepEnd checkpoint 统一提交**：artifact 消息 + artifact_paths 与轮次消息同事务原子落库，遵守 `coding-rule.md` §10.1 唯一写入口红线；SSE 事件不受影响、始终即时发送。
6. **artifact 消息不进 LLM 上下文**：Artifact 块仅用于前端展示与历史回放；构建推理上下文时过滤掉 Artifact 块（provider 序列化未知块类型可能报错），`write_file` 的 tool_result 消息已承载文件写入事实，LLM 侧信息不缺失。

### 备选方案对比

| 维度 | 备选方案 | 优点 | 缺点 | 结论 |
|------|---------|------|------|------|
| 文件访问方式 | A. gateway 静态 media 路由直读 workspace | 零新增依赖、一期最简、鉴权可控 | gateway 与 worker 需共享 workspace 文件系统 | **采纳（Q1 已确认）** |
| | B. 对象存储（MinIO/S3/OSS）上传 | URL 永久、跨实例可用 | 新增基础设施 + 上传链路，非"极简" | 备选（二期按需） |
| | C. 存储抽象接口（本地/对象可切换） | 演进空间大 | 一期过度设计 | 放弃 |
| 事件形态 | A. 复用 Custom→RAW 单发事件（固定 event_type） | 最小改动、符合 ADR-007/012 | 需固定约定 event_type 命名 | **采纳（Q2 已确认）** |
| | B. 新增专用内部事件变体（如 `ArtifactWritten`）→ RAW | 类型显式、语义最清晰 | 多一个枚举变体与翻译分支 | 备选 |
| | C. 启用 AG-UI 官方 CUSTOM 事件 | 官方扩展位 | 违反 ADR-007「CUSTOM 不做」既有约定 | 放弃 |
| path 形态 | A. workspace 相对路径（如 `data.json`），前端拼 media URL | 不依赖 URL 前缀、可移植、双处一致 | 前端需掌握 media URL 模板 | **采纳（Q3 已确认）** |
| | B. 完整 URL（含主机/端口前缀） | 前端可直接使用 | 绑定部署前缀、跨环境不可移植 | 放弃 |
| DB 写入时机 | A. write_file 完成即独立事务写入（新增专用写入口） | 消息即时可见、崩溃不丢 | 散落写入口，违反 §10.1 唯一写入口红线 | 备选 |
| | B. 随 StepEnd checkpoint 统一提交 | 遵守红线、同事务原子、与轮次消息一致 | DB 记录延迟到轮末（毫秒级；事件仍即时） | **采纳（Q4 已确认）** |

## 理由

1. **一期极简优先**：media 路由直读 workspace 零新增基础设施，与"一期极简"目标一致；对象存储 / 存储抽象留待二期按需引入（对比表 A vs B vs C）。
2. **事件只传路径、不传内容**：文件已可经 URL 访问，无需三段式流式搬运内容；事件从 N 段降为 1 个，SSE 帧数与旁路开销同步下降。
3. **废弃而非删除**：旧机制代码与 DSL 规则表保留（用户明确"不删"），可随时回退；停用装配即时扣掉旁路性能（channel send + 增量解析）。
4. **复用 Custom→RAW 通道最合规**：AG-UI 官方无产物事件，扩展位只有 RAW / CUSTOM / META_EVENT，而 ADR-007/012 已定 CUSTOM 与 META_EVENT 不做、一律走 RAW——新事件走既有通道是唯一不违约的形态，前端按 `source + event_type` 路由即可。
5. **artifact_paths 提供会话级产物索引**：配合 ADR-026 的断连重订阅 + REST 补齐，刷新后产物清单可恢复；`text[]` 列形态简单，无需新表。
6. **artifact 消息独立于 LLM 上下文**：既满足"messages 表留痕、前端展示"的诉求，又避免 provider 序列化未知块类型报错；write_file 的 tool_result 消息本就承载写入事实，LLM 上下文不缺失。
7. **checkpoint 统一提交（Q4 已确认）**：artifact 消息与 artifact_paths 随轮次消息同事务落库，崩溃时要么全有要么全无，保持审计链完整；事件侧即时发送，用户可见性不受影响。
8. **相对路径形态可移植（Q3 已确认）**：path 只存 workspace 相对路径、由前端拼 media URL，不绑定部署主机/端口前缀，跨环境可移植；同一相对路径同时用于 artifact_paths 索引与 SSE 事件，双处一致、无换算成本。

## 正面后果

- 前端可经 URL 直接访问 / 预览产物文件（HTML 报告、SVG、数据文件等），产物"看得见摸得着"。
- 事件链路变轻：单发事件替代三段式，旁路装配停用，SSE 帧数与每 emit 开销下降。
- 会话级产物索引（artifact_paths）+ 消息流产物块（artifact 消息），刷新 / 断连重订阅后可恢复产物清单。
- 旧机制代码与数据保留，可随时回退；ADR-013 状态显式标记废弃，存档与实现一致。

## 负面后果与缓解

- **media 路由暴露 workspace 文件**（数据安全风险）。
  - 缓解：JWT 鉴权 + 会话归属校验（同其它业务端点）+ 路径越界防护（复用工具层 `resolve_workspace_path` 校验思路）；仅暴露白名单产物类型。
- **artifact 消息混入 messages 表**：若注入 LLM 上下文，provider 序列化未知块类型可能报错。
  - 缓解：决策 6——构建推理上下文时过滤 Artifact 块；`load_recent_messages` / 上下文组装两处同步过滤。
- **旧 ArtifactSink 机制废弃**：依赖 DSL 三段式产物事件的前端渲染需迁移到新单发事件；`agent_artifact_rules` 规则不再生效。
  - 缓解：代码保留、标注废弃，前端按新 event_type 迁移；本期不再消费 DSL 规则。
- **路径双处登记**（artifact_paths + artifact 消息）存在轻微冗余。
  - 缓解：语义不同（会话级索引 vs 消息流展示），冗余量级可忽略，不做去重。
- **gateway 与 worker 共享 workspace 文件系统**（部署约束）。
  - 缓解：同机部署或共享卷（部署层处理，非本决策范围）；若无法共享则退化为对象存储方案（Q1 备选 B）。

---

## 修订记录

| 日期 | 变更摘要 |
|------|---------|
| 2026-08-16 | 初次建档：产物文件 media 路径访问 + conversations.artifact_paths 列 + 单发产物 SSE 事件 + write_file 成功三动作；废弃 ADR-013 三段式产物事件与 ArtifactSink 旁路（代码保留、装配停用） |
| 2026-08-16 | Q1-Q4 经流水线问答全部确认（均采纳推荐方案）：Q1 gateway 静态 media 路由（GET /media/...，JWT+会话归属校验）；Q2 复用 Custom→RAW 单发事件（event_type=artifact-file-written，payload 仅 path）；Q3 path 存 workspace 相对路径（前端拼 media URL）；Q4 DB 随 StepEnd checkpoint 同事务提交（SSE 仍即时）。决策定稿，备选方案对比表同步更新 |
| 2026-09-02 | 决策 5「覆盖写登记语义」与「路径双处登记不去重」被 ADR-034 修订：已登记 path 再次写入改为覆盖登记（不新增 artifact 消息、发 artifact-updated 事件、artifacts 索引按 path 去重）；新增 edit_file 工具复用产物登记。首次登记三动作不变 |

> Q1-Q4 已全部经流水线问答确认，最终选择见上文「决策」与「备选方案对比表」。
