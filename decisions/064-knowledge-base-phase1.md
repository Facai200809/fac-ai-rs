# ADR-064：知识库一期（pgvector + 解析插件 + 自动流水线 + 三层门禁）

> **状态**：Accepted
> **日期**：2026-11-18
> **关联决策**：调研报告 `docs/research/知识库构建技术调研报告.md`（输入，非决策）

---

## 背景与问题

- FacAI 智能体上下文目前只来自会话历史与外部工具（MCP），缺少"项目知识"能力（文档问答、私有语料检索）。
- 用户已确认产品形态（调研报告第 9 章）：前端上传 markdown → 流水线自动解析/切片/向量化 → agent 关联知识库后可检索；一期仅 markdown，但解析环节必须留插件占位，下游链路二期扩展零改动。
- 硬约束：**未与 agent 关联的知识库绝不进入 agent 上下文**（门禁）；知识库属行为契约级改动，需同步 `spec/`。
- 原则：利于长期迭代、规范化、工程化，不做 demo 式迭代，不在地基上偷懒。

## 决策

1. **存储**：pgvector 作为向量存储，复用现有 PostgreSQL（事务/迁移/备份/sea-orm 一套体系），HNSW 索引；一期不引入 Qdrant/Neo4j 等独立组件。检索层以 trait 抽象（`RetrievalStage`），保留后续外挂专用向量库的后路。`CREATE EXTENSION IF NOT EXISTS vector` 在 migration 中执行。
2. **解析插件化**：定义 `DocumentParser` trait，输出统一 Markdown 中间格式；按扩展名/MIME 注册路由。一期仅实现 `MarkdownParser`（透传 + 规范化），注册表机制天然支持二期新增 PDF/DOCX/HTML 解析器，下游零改动。
3. **切片**：结构化切分器（按 markdown 标题层级/段落边界，带 heading path 与字符区间元数据，支持目标长度与重叠），一期自研轻量实现，不为 token 精确计数引入重依赖；chunk 全量落 `kb_chunk` 表（原文 + 元数据），这是二期 KG 抽取补跑与 embedding 重建的同一数据入口。
4. **EmbeddingProvider trait**：`embed(texts) -> Vec<Vec<f32>>`，配置化选择 provider/model/dim。一期实现 OpenAI 兼容 HTTP provider（覆盖 OpenAI/Jina/阿里/智谱/Ollama/TEI 等兼容端点）；chunk 落库记录 `embedding_model` 与 `embedding_dim`，换模型走全量重建（复用 chunk，不重新解析）。
5. **自动流水线**：worker 承载 ingestion 状态机 `uploaded → parsing → chunking → embedding → ready / failed(可重试)`，每步落库、失败短路、错误可追溯；复用现有 worker 主循环的 job 源注册模式（与 run job / skill import job 并列）。
6. **Agent ↔ KB 关联与三层门禁**（硬约束，缺一不可）：
   1. 工具注册门禁：`kb_search` 工具仅在 agent 会话初始化时按其**已关联且启用**的 KB 装配，未关联则工具不可见；
   2. 检索执行门禁：检索服务层以 `agent_kb_binding` 为准做白名单校验，不信任调用方传入 kb_id，越权拒绝并告警日志；
   3. 存储层隔离：chunk/向量查询强制带 kb_id + tenant_id 过滤；租户校验在门禁之前。
   - 该门禁为行为契约级改动，同步 `spec/`。
7. **检索一期形态**：纯向量检索（cosine，HNSW）Top-K + 引用溯源（chunk → 文档 → 位置）；`kb_search` 作为 agent 工具接入（agentic RAG，模型自行决定是否检索）。中文 BM25 混合检索、rerank、命中测试 API 归二期。
8. **二期/三期占位**（只留接口，不实现）：
   - `KgExtractor` trait 作为流水线可选 stage 占位（三期 KG 抽取）；
   - `kb_chunk` 表保存结构化元数据，支持从存量 chunk 补跑任何后置 stage；
   - `RetrievalStage` trait 支撑二期插入混合检索/KG 检索 stage 参与 RRF 融合。

### 备选方案对比（存储）

| 备选方案 | 优点 | 缺点 | 结论 |
|---------|------|------|------|
| pgvector | 复用现有 PG 体系；HNSW；与 FTS/KG 路线兼容 | 千万级以上/超高 QPS 不如专用库 | 采纳 |
| Qdrant | Rust 原生、payload 过滤强 | 新增独立组件与运维 | 放弃（检索 trait 留后路） |
| 集成 Dify 等平台 | 功能面全 | 架构不符、依赖反向、维护外移 | 放弃 |

## 理由

1. pgvector 与现有栈（PostgreSQL + sea-orm + sea-orm-migration）成本最低、一致性最好；sea-orm 2.0 原生支持 `postgres-vector`，无需引入额外类型桥接依赖。
2. 解析器输出统一 Markdown 中间格式，是一期/二期格式扩展之间唯一稳定的契约点；先定死中间格式可保证二期解析插件"只加不改"。
3. chunk 落表且带结构化元数据，使 embedding 模型切换、失败补跑、二期 KG 抽取共用同一入口，避免重复上传/重复解析。
4. Embedding 走 trait + 配置，与现有 LLM provider 层设计同构；OpenAI 兼容端点一个实现覆盖绝大多数云/本地供应商。
5. 门禁落在工具注册、服务层、存储层三处，任何单层被绕过（如新增调用方）都不致越权。

## 正面后果

- 一期交付完整可用链路：上传 → 自动流水线 → agent 检索（含引用溯源），进度可视、失败可重试。
- 二期（混合检索/rerank/命中测试）与三期（KG）均有明确扩展点，不需要动存量链路与存储架构。
- 向量能力内聚在 PG，运维面不扩大。

## 负面后果与缓解

- pgvector 过滤在索引扫描后生效，多 KB/多租户过滤可能稀释召回：一期规模内影响有限，后续按需启用 iterative scan 或按 kb 分区（已在决策中登记为二期观察项）。
- 部署环境需允许安装 `vector` 扩展：自建 Docker 可控；托管 PG 需确认，migration 失败信息明确提示该项。
- 自研切片器不按精确 token 计数：以结构边界 + 字符近似长度控制，二期可替换/增强，不影响下游接口。
- embedding 维度在列上需固定（HNSW 索引按列建）：schema 采用不带维度约束的 `vector` 列 + 按 model/dim 记录与重建流程约束，避免换模型改表结构。

## 修订记录

| 日期 | 变更摘要 |
|------|---------|
| 2026-11-18 | 初次建档：一期知识库方案（pgvector、解析插件、自动流水线、三层门禁、kb_search 工具、二三期占位） |
