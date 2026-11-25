# 06 kbval 扩展 + 测试 + 契约

## kbval

- `kg-smoke` 子命令：临时 kb（kg_enabled=true）→ 内联 ingestion（含 KG 抽取，需配置 kg 模型与 embedding；未配置则断言"通道关闭降级"路径）→ 断言：kb_entities/kb_entity_relations/kb_chunk_entities 非空且 tenant/kb 归属正确 → 构造含实体的 query 跑 hybrid_search_kb → 断言 KG 通道命中（kg_score 非空）或明确降级 → 门禁断言（未关联 kb 检索为空）→ 清理临时 kb 及三表行。
- `eval` 增 `--kg` 开关：同一数据集跑两遍（开/关 KG 通道），输出对比指标（Recall@K / MRR@K / nDCG@K 与 Δ）。启用依赖 kg 模型配置，缺省维持二期行为。

## 数据集

`deploy/kbval/fetch_dataset.sh` 增 HotpotQA 多跳集转换（gold 段落标注，与既有 JSONL 格式对齐）。**评测产生的下载原始数据/临时 kb 属测试数据，验证完成即清理（本次需求明确要求），不入仓。**

## 测试（src/test/unit/kb_test.rs 或新 kg_test.rs）

- 名称归一纯函数（全角/大小写/空白）。
- 抽取 JSON 解析容错（围栏剥离、非法 JSON 重试语义）。
- 关键词 prompt 解析。
- `apply_extract` 的合并语义：同名实体合并 weight 累加、aliases 并集（需 PG 的测试走 integration；纯逻辑部分抽出为纯函数测）。
- `rrf_fuse` 三通道（含 kg_score 明细合并）。

## 契约同步（facai-contract 清单）

- spec/database-contract.md：三张新表 + kb.kg_enabled。
- spec/migration-contract.md：m20261125_000001_kb_kg 登记。
- spec/api-contract.md：hit-test 增 kg_score。
- spec/agent-contract.md：kb_search 输出明细增 kg_score（签名不变）。
