# 步骤 6：kbval 验证模块

> 文件：`src/kbval/{mod,dataset,metrics,smoke,eval}.rs`、`src/cli/kbval.rs`、`src/cli/mod.rs`、`src/main.rs`、`src/test/unit/kbval_metrics_test.rs`
> 依赖：步骤 3

## 目标

独立顶层验证模块（ADR-065 决策 5）：`fac kbval smoke`（端到端冒烟）与 `fac kbval eval`（数据集评测，Recall@K/MRR@K/nDCG@K）。

## 核心定义

```rust
// src/kbval/mod.rs：入口编排；依赖方向：kbval → shared::{kb, config, db, models}，不引 gateway/worker
pub struct KbvalConfig { pub db_url: String, pub config_path: PathBuf, pub no_vector: bool, pub keep: bool }

// dataset.rs：JSONL 数据集格式
pub struct DatasetCorpusDoc { pub title: String, pub content: String }
pub struct DatasetQuery { pub query: String, pub relevant_titles: Vec<String> }
pub struct Dataset { pub corpus: Vec<DatasetCorpusDoc>, pub queries: Vec<DatasetQuery> }
pub fn load_dataset(path: &Path) -> Result<Dataset> { ... }

// metrics.rs：纯函数（单测归口 src/test/unit）
pub fn recall_at_k(ranked: &[bool], k: usize) -> f64 { ... }
pub fn mrr_at_k(ranked: &[bool], k: usize) -> f64 { ... }
pub fn ndcg_at_k(ranked: &[f64], k: usize) -> f64 { ... }

// smoke.rs：临时 kb → 内联 ingestion（复用 worker::kb_pipeline 函数）→ 门禁断言 → 混合检索断言 → 清理
// eval.rs：语料按 title 切片入库 → 逐 query 跑生产检索路径（KbService 同一函数）
//          → 以 relevant_titles 对应 chunk 命中为判定 → 指标宏平均 → 输出表 + JSON
```

CLI：`fac kbval <smoke|eval>` 子命令（clap，读 config.toml 复用 AppConfig 装载）。

## 调用关系

```
fac kbval eval --dataset x.jsonl [--no-vector] [--top-k 10]
  └→ 连接 DB + 迁移检查 → 建临时 kb（prefix kbval_，结束清理）
       └→ corpus → kb_pipeline::process_document（内联 ingestion，与 worker 同源）
       └→ queries → KbService 混合检索（生产路径）→ relevant chunk 判定 → metrics
```

## 设计要点

1. 评测必须复用生产检索路径（同一 service/SQL/参数，二次调研 §3.4），否则指标不可信。
2. `--no-vector`：跳过 embedding provider（离线可跑），只评关键词通道与融合链路。
3. 相关性判定：query 标注 relevant_titles；某 chunk 的所属文档 title ∈ 标注即相关（corpus 文档为独立小文档，title 即知识单元）。
4. smoke 断言：门禁（未关联检索为空、assert_agent_kbs 拒绝）、混合检索命中预期关键词、临时资源清理。
