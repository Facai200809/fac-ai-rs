//! kbval 评测数据集装载（ADR-065 决策 5）。
//!
//! JSONL 两种行（kind 区分）：
//! `{"kind":"corpus","title":...,"content":...}`
//! `{"kind":"query","query":...,"relevant_titles":[...]}`
//!
//! 内置集见 `deploy/kbval/datasets/`；开源数据集经 `deploy/kbval/fetch_dataset.sh`
//! 下载并转换为本格式（BEIR SciFact / CMRC 等，见二次调研 §3）。

use serde::Deserialize;
use std::path::Path;

/// 语料文档（title 即知识单元标识，相关性标注以其为锚）
#[derive(Clone, Debug, Deserialize)]
pub struct CorpusDoc {
    pub title: String,
    pub content: String,
}

/// 查询与相关性标注（relevant_titles：与该 query 相关的语料文档 title）
#[derive(Clone, Debug, Deserialize)]
pub struct QueryCase {
    pub query: String,
    pub relevant_titles: Vec<String>,
}

/// 数据集
#[derive(Clone, Debug)]
pub struct Dataset {
    pub corpus: Vec<CorpusDoc>,
    pub queries: Vec<QueryCase>,
}

#[derive(Deserialize)]
#[serde(tag = "kind")]
enum Row {
    #[serde(rename = "corpus")]
    Corpus(CorpusDoc),
    #[serde(rename = "query")]
    Query(QueryCase),
}

/// 装载并基本校验数据集（空语料/空查询/标注悬空均报错）。
pub fn load_dataset(path: &Path) -> anyhow::Result<Dataset> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| anyhow::anyhow!("读取数据集 {path:?} 失败: {e}"))?;
    let mut corpus = Vec::new();
    let mut queries = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with("//") {
            continue;
        }
        let row: Row = serde_json::from_str(line)
            .map_err(|e| anyhow::anyhow!("数据集第 {} 行解析失败: {e}", i + 1))?;
        match row {
            Row::Corpus(c) => corpus.push(c),
            Row::Query(q) => queries.push(q),
        }
    }
    if corpus.is_empty() {
        anyhow::bail!("数据集无 corpus 行");
    }
    if queries.is_empty() {
        anyhow::bail!("数据集无 query 行");
    }
    let titles: std::collections::HashSet<&str> =
        corpus.iter().map(|c| c.title.as_str()).collect();
    for q in &queries {
        let dangling: Vec<&String> = q
            .relevant_titles
            .iter()
            .filter(|t| !titles.contains(t.as_str()))
            .collect();
        if !dangling.is_empty() {
            anyhow::bail!(
                "query「{}」标注了语料中不存在的 title: {dangling:?}",
                q.query
            );
        }
    }
    Ok(Dataset { corpus, queries })
}
