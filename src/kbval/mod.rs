//! kbval——知识库检索独立验证模块（ADR-065 决策 5）。
//!
//! 与 gateway/worker/agent 平级的顶层模块，承载两类验证（`fac kbval` 子命令）：
//! - `smoke`：端到端冒烟——临时 kb → 内联 ingestion（复用 `shared::kb::pipeline`，
//!   与 worker 同源）→ 门禁断言 → 混合检索断言 → 清理；
//! - `eval`：数据集评测——语料/标注 query JSONL → 生产检索路径（`KbService`）→
//!   Recall@K / MRR@K / nDCG@K。
//!
//! 依赖方向：本模块只引 `shared::`（kb / config / db / models），不引 gateway / worker /
//! agent（worker 的流水线存储段已下沉 `shared::kb::pipeline` 供两边共用）。

pub mod dataset;
pub mod eval;
pub mod harness;
pub mod metrics;
pub mod kg_smoke;
pub mod smoke;

use clap::Subcommand;

/// `fac kbval` 子命令
#[derive(Subcommand)]
pub enum KbvalCommand {
    /// 端到端冒烟：临时 kb + 内联 ingestion + 门禁与检索断言（需 PG 与迁移已应用）
    Smoke {
        /// 结束后保留临时 kb（调试用，缺省清理）
        #[arg(long)]
        keep: bool,
    },
    /// KG 冒烟：临时 kb（kg_enabled）+ 内联 ingestion 含 KG 抽取 + 三表与通道断言
    KgSmoke {
        /// 结束后保留临时 kb（调试用，缺省清理）
        #[arg(long)]
        keep: bool,
    },
    /// 数据集评测：JSONL（corpus/query 行）跑生产检索路径输出指标
    Eval {
        /// 数据集路径（deploy/kbval/datasets/*.jsonl）
        #[arg(long)]
        dataset: String,
        /// 启用 KG 通道（ADR-067：开/关对比评测；需 [kb] kg 配置齐全）
        #[arg(long, default_value_t = false)]
        kg: bool,
        /// 返回条数 K
        #[arg(long, default_value_t = 10)]
        top_k: usize,
        /// 离线模式：跳过 embedding（仅关键词通道 + 融合链路）
        #[arg(long, default_value_t = false)]
        no_vector: bool,
        /// 只跑前 N 条 query（快速验证）
        #[arg(long)]
        limit: Option<usize>,
        /// 结束后保留临时 kb（复用已入库语料调试用）
        #[arg(long)]
        keep: bool,
    },
}

/// kbval 入口（cli::run 分发）。
pub fn run(cfg: &crate::shared::config::loader::AppConfig, cmd: KbvalCommand) -> anyhow::Result<()> {
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async move {
        match cmd {
            KbvalCommand::Smoke { keep } => smoke::run(cfg, keep).await,
            KbvalCommand::KgSmoke { keep } => kg_smoke::run(cfg, keep).await,
            KbvalCommand::Eval {
                dataset,
                top_k,
                no_vector,
                kg,
                limit,
                keep,
            } => {
                eval::run(cfg, &dataset, top_k, no_vector, kg, limit, keep).await
            }
        }
    })
}
