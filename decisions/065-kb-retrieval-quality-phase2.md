# ADR-065：知识库检索质量二期（混合检索 + RRF + rerank + 命中测试 + 验证模块）

> **状态**：Accepted
> **日期**：2026-11-24
> **关联决策**：ADR-064（知识库一期，本决策为其"二期检索质量"路线落地）；调研输入 `docs/research/知识库构建技术调研报告.md`（一期）、`docs/research/知识库检索质量二次调研.md`（本次）

---

## 背景与问题

- 一期（ADR-064）已交付：markdown 上传 → 解析/切片/向量化流水线 → pgvector 纯向量检索 → `kb_search` 工具 + 三层门禁。基本功能已具备。
- 纯向量检索的已知短板：**精确关键词、编号、专有名词、罕见缩写**召回差（embedding 把字面信号抹掉了）；单一排序无字面校准。
- 业界共识路线（一期调研已预告）：混合检索（向量 + 关键词 BM25）→ RRF 融合 → rerank 精排。二期把这条链路落地，并补上"质量可度量"的缺口——没有检索评测，任何质量改动都是盲调。
- 部署约束：目标 PG 不能假设可安装 `zhparser` / `pg_jieba` 中文分词扩展（托管 PG 不可控），中文关键词召回必须有不依赖扩展的方案。
- 验收要求（本次需求）：二次调研 + 严密计划 + 执行 + **下载开源数据集验证**；端到端/冒烟验证可加专门接口，**最好独立出一个模块**。

## 决策

1. **混合检索（双通道 + RRF 融合）**：检索链路升级为"向量通道（一期 pgvector HNSW cosine）+ 关键词通道（PG FTS，`ts_rank_cd`）"并行召回各 `recall-n` 条（默认 50），按 RRF（Reciprocal Rank Fusion，k=60）融合排序，取 `top_k`。融合在应用层完成（两侧各自带同样硬过滤的 SQL，`kb_id = ANY(白名单)` + `tenant_id` + `status='ready' AND stale=false`，门禁语义不变）。`RetrievalStage` trait 保留：向量通道仍是 stage 实现；关键词通道按 kb 原生实现（无外部依赖），与向量通道在 `KbService` 汇合融合。
2. **中文关键词通道：应用侧分词，不依赖 PG 分词扩展**。自研轻量分词器（纯函数）：CJK 连续串切**双字 bigram**，拉丁/数字串切词，标点/空白剔除。chunk 入库时由流水线生成空格分隔的 `content_tokens` 落 `kb_chunks.content_tokens`；`content_tsv tsvector` 为生成列（`GENERATED ALWAYS AS to_tsvector('simple', content_tokens) STORED`，PG12+），建 GIN 索引。查询侧用同一分词器生成 query tokens，以 `websearch_to_tsquery('simple', tokens 以 " or " 连接)` 匹配、`ts_rank_cd` 排序。存量 chunk 由迁移按 `content` 一次性补齐 tokens（应用侧分词在迁移中以内置纯函数逻辑重放——迁移内不引业务模块，直接实现同口径的独立函数，单测断言两侧输出一致）。向量通道 HNSW 查询前 `SET LOCAL hnsw.ef_search >= recall-n`（默认 40 召回不足，二次调研 §1.1）。
3. **Rerank（可选精排段）**：定义 `RerankProvider` trait（`rerank(query, docs) -> Vec<(index, score)>`），实现 Jina/Cohere/SiliconFlow 风格 OpenAI 兼容 `/rerank` HTTP 端点；`[kb] rerank-enable / rerank-base-url / rerank-api-key / rerank-model` 配置，**缺省不启用**（仅 RRF 序）。启用时对融合后 `recall-n` 候选重排取 `top_k`；rerank 调用失败降级为 RRF 序并 warn（检索永不因精排失败而失败）。该 trait 是后续本地 cross-encoder 或 KG 分数注入的同一扩展点。
4. **命中测试 API（管理面）**：`POST /kb/{id}/hit-test`（`query`、`top_k`），tenant 归属校验（ADR-059 同口径），返回 hits 附各通道明细（vector_score / keyword_score / rrf_score / rerank_score）。管理面不做 agent 白名单（属知识库管理，非 agent 上下文注入），与 `kb_search` 工具路径分离；`spec/api-contract.md` 同步。
5. **独立验证模块 `kbval` + CLI 子命令 `fac kbval`**（新顶层模块，与 gateway/worker/agent 平级，满足"独立出一个模块"要求）：
   - `fac kbval smoke`：对目标库做端到端冒烟——临时建 kb → 内联跑 ingestion（复用 worker 流水线函数，不依赖 worker 进程）→ 断言门禁语义（未关联检索为空、越权拒绝）→ 混合检索命中断言 → 清理临时 kb；
   - `fac kbval eval`：数据集评测——JSONL 数据集（`corpus`：title/content 文档集；`queries`：query + 相关文档/标题标注），内联 ingest 后跑检索，输出 Recall@K / MRR@K / nDCG@K 与逐 query 明细；`--no-vector` 可离线只评关键词通道（无需 embedding 端点）；
   - **数据集**：内置小规模中文 markdown 评测集（`deploy/kbval/datasets/`，含 corpus + 标注 queries，可回归）；另提供下载脚本 `deploy/kbval/fetch_dataset.sh` 拉取开源数据集（选择轻量、标注 chunk 级的 RAG 检索集，见二次调研报告），转成本模块 JSONL 格式做真实评测。
6. **配置与契约同步**：`KbConfig` 增 `recall-n` / rerank 段；`spec/`（api / database / agent / config 段）同步；migration 新增 `content_tokens` / `content_tsv` + GIN 索引。

### 备选方案对比（中文关键词通道）

| 备选方案 | 优点 | 缺点 | 结论 |
|---------|------|------|------|
| zhparser / pg_jieba 扩展 | 分词质量最好 | 托管 PG 不可控，部署面扩大 | 放弃（登记为可选增强） |
| 应用侧 CJK bigram + simple tsvector | 零部署依赖、确定性、可测 | bigram 无语义、索引略胖 | 采纳 |
| BGE-M3 稀疏向量第三通道 | 语义级稀疏召回 | 兼容端点普遍不支持 sparse 返回 | 放弃（留作后续增强） |

## 理由

1. RRF 无需调参、对两路分数尺度不敏感，是混合检索的工业默认；应用层融合避免跨通道 SQL 复杂化，门禁过滤两侧同口径。
2. bigram 对中文检索是经过验证的工程近似（覆盖所有 2 字以内相邻共现），配合 `ts_rank_cd` 已能补足向量通道的字面短板；生成列把分词一致性固化在库内，不依赖写入方自觉。
3. rerank 走 provider trait + 兼容端点，与一期 `EmbeddingProvider` 同构；缺省关闭保证升级零破坏。
4. 检索质量必须可度量：`kbval` 把 ingestion、门禁、检索做成可脚本化验证的闭环，评测指标（Recall/MRR/nDCG）成为后续任何调参的回归基线。

## 正面后果

- 精确关键词/编号/专名类查询召回显著改善；rerank 启用后 Top-K 精度进一步提升。
- 命中测试 API 让前端可做"分段命中测试"体验，同时是 kbval 的复用入口。
- 质量改动从此有基线：`fac kbval eval` 一条命令产出指标。

## 负面后果与缓解

- `content_tokens` 增加存储（约为原文的 0.6–1 倍）：可接受，chunk 本身已是文本；GIN 索引写入开销在 ingestion 侧可承受。
- bigram 分词无语义聚合，长词（≥4 字）召回弱于真分词器：由向量通道兜底；zhparser 登记为部署可控环境的可选增强。
- 迁移需对存量 chunk 回填 tokens：数据量大时迁移耗时上升，回填按批执行。
- rerank 引入一次额外 HTTP 往返：仅对融合候选（≤recall-n）一次调用，且失败降级不阻塞。

## 修订记录

| 日期 | 变更摘要 |
|------|---------|
| 2026-11-24 | 初次建档：二期检索质量方案（混合检索 + RRF、应用侧中文分词 FTS、可选 rerank provider、命中测试 API、kbval 独立验证模块与数据集评测） |
