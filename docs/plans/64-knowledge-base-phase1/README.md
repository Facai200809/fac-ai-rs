# 知识库一期实现计划（ADR-064）

> 决策依据：`decisions/064-knowledge-base-phase1.md`；调研输入：`docs/research/知识库构建技术调研报告.md`。
> 范围：pgvector 存储 + markdown 解析插件占位 + 结构化切片 + OpenAI 兼容 EmbeddingProvider + worker 自动流水线 + gateway 管理/关联 API + `kb_search` 工具与三层门禁 + 二/三期 trait 占位 + spec/ 契约同步。

## 步骤总览

| 文件 | 步骤 |
|---|---|
| 01-models-migration.md | models（kb/kb_document/kb_chunk/agent_kb_binding）+ migration（CREATE EXTENSION vector、建表、HNSW 索引） |
| 02-shared-kb-core.md | `shared/kb` 模块：DocumentParser 插件路由、结构化切片器、KgExtractor 占位 trait |
| 03-embedding-retrieval.md | EmbeddingProvider trait + OpenAI 兼容实现、RetrievalStage trait + 向量检索实现（门禁白名单/租户过滤） |
| 04-worker-pipeline.md | worker ingestion 流水线（状态机、失败短路、重试、re-embed 重建入口） |
| 05-gateway-api.md | gateway `/kb` 管理 API（CRUD/上传/进度/重试/删除）与 `/kb/{id}/agents` 关联配置 API |
| 06-agent-tool-gating.md | `kb_search` 工具 + 会话初始化装配门禁 + config `[kb]` 段 |
| 07-contract-tests.md | spec/ 契约同步 + 测试归口 + selfcheck |

## 全局约束

- 依赖方向：`shared/kb` 不引 agent/gateway/worker；worker 引 shared；agent 引 shared。
- 测试归口 `src/test/`（kb 相关：parser/切片器/门禁白名单纯函数测试）。
- 向量列 `vector`（不带维度约束），写入走 sea-orm `postgres-vector` feature 的 `pgvector::Vector`；HNSW 索引在 migration 中以 raw SQL 创建。
- 门禁三层：工具装配（agent）、服务层白名单（shared/kb retrieval）、存储层过滤（SQL 必带 kb_id ∈ 白名单 + tenant_id）。
