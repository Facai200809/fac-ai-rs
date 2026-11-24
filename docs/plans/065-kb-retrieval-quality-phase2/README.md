# 计划 065：知识库检索质量二期（混合检索 + RRF + rerank + 验证模块）

> 决策依据：ADR-065（Accepted）；调研输入 `docs/research/知识库检索质量二次调研.md`
> 验证命令：`cargo test --lib kb`、`bash .workbuddy/skills/facai-selfcheck/scripts/selfcheck.sh`、`fac kbval smoke`、`fac kbval eval --dataset deploy/kbval/datasets/builtin-zh.jsonl`

## 目标

检索链路从纯向量升级为「向量 + 关键词（PG FTS）双通道 RRF 融合 → 可选 rerank 精排」，提供命中测试 API 与独立验证模块 `kbval`（冒烟 + 开源数据集评测，Recall/MRR/nDCG），门禁语义不变。

## 架构总览

```
src/shared/kb/
├── mod.rs             ← 登记新模块
├── tokenizer.rs       ← 新增：FTS 分词器（CJK bigram + latin 词元，纯函数）
├── retrieval.rs       ← 扩展：KeywordRetrievalStage + RRF 融合 + 通道分数字段
├── rerank.rs          ← 新增：RerankProvider trait + Jina/Cohere 兼容 HTTP 实现 + Noop
├── service.rs         ← 扩展：KbService 融合检索 + rerank 编排
└── embedding.rs       ← 不变

src/shared/config/loader.rs   ← KbConfig 增 recall-n / rerank-* 段
src/migration/m20261124_000001_kb_hybrid.rs ← content_tokens / content_tsv 生成列 + GIN + 存量回填
src/worker/kb_pipeline.rs     ← insert_chunks 回填 content_tokens
src/gateway/handler/business/kb.rs + src/shared/schema/kb.rs ← POST /kb/{id}/hit-test
src/kbval/                    ← 新增顶层模块（mod/dataset/metrics/smoke/eval）
src/cli/kbval.rs + mod.rs     ← fac kbval 子命令
src/test/unit/kb_test.rs 等   ← 单测
deploy/kbval/datasets/builtin-zh.jsonl + fetch_dataset.sh ← 内置评测集 + 开源数据集下载
spec/*.md                     ← 契约同步
```

## 步骤索引

| 步骤 | 文件 | 内容 | 依赖 |
|---|---|---|---|
| 1 | [01-分词器与FTS列](./01-分词器与FTS列.md) | 分词器 + migration + pipeline 回填 | - |
| 2 | [02-关键词通道与RRF融合](./02-关键词通道与RRF融合.md) | KeywordRetrievalStage + rrf::fuse | 1 |
| 3 | [03-混合检索服务](./03-混合检索服务.md) | KbService 双通道编排 + 通道分数 | 2 |
| 4 | [04-RerankProvider](./04-RerankProvider.md) | rerank trait + HTTP 实现 + 配置 + 接入 | 3 |
| 5 | [05-命中测试API](./05-命中测试API.md) | hit-test 端点 + DTO | 3（4 可选增强返回） |
| 6 | [06-kbval验证模块](./06-kbval验证模块.md) | metrics/dataset/smoke/eval + CLI | 3 |
| 7 | [07-评测数据集](./07-评测数据集.md) | 内置中文集 + 开源数据集下载脚本 | 6 |
| 8 | [08-契约同步与验收](./08-契约同步与验收.md) | spec 同步 + selfcheck + kbval 全量跑 | 1-7 |

## 依赖关系图

```
1 → 2 → 3 → 4 → 5
          └→ 6 → 7
1..7 → 8
```

## 约定

- 依赖方向：kbval（应用层）只引 shared::kb 与 cli 基建；shared::kb 不引应用层。
- 检索 SQL 恒为原生 SQL（Statement + 参数绑定），列名来自常量映射。
- 中文注释；错误 anyhow::bail + tracing::warn 降级；测试归口 src/test/unit。
