#!/usr/bin/env bash
# 开源评测数据集下载与转换（ADR-065 决策 5 / 二次调研 §3）。
#
# 用法：
#   bash deploy/kbval/fetch_dataset.sh scifact [N]     # BEIR SciFact（英文，5183 docs / 300 q）
#   bash deploy/kbval/fetch_dataset.sh nfcorpus [N]    # BEIR NFCorpus（英文，3633 docs / 323 q）
#   bash deploy/kbval/fetch_dataset.sh hotpotqa [N]    # BEIR HotpotQA 多跳（ADR-067 KG 通道评测，90519 docs / 7405 q；建议 N<=100）
#
# 依赖：python3 + huggingface_hub（pip install huggingface_hub）。下载后转换为
# kbval JSONL 格式输出到 deploy/kbval/datasets/<name>.jsonl，之后：
#   fac kbval eval --dataset deploy/kbval/datasets/scifact.jsonl [--limit 50]
# （英文集必须启用向量通道评测；--no-vector 仅适合中文关键词通道回归）
set -euo pipefail

NAME="${1:-scifact}"
LIMIT_Q="${2:-100}"   # 评测 query 条数上限（控制单次评测时长）
OUT_DIR="$(cd "$(dirname "$0")" && pwd)/datasets"
mkdir -p "$OUT_DIR"

case "$NAME" in
  scifact)  REPO="BeIR/scifact";  CORPUS_FILE="corpus.jsonl"; QRELS="qrels/test.tsv" ;;
  nfcorpus) REPO="BeIR/nfcorpus"; CORPUS_FILE="corpus.jsonl"; QRELS="qrels/test.tsv" ;;
  hotpotqa) REPO="BeIR/hotpotqa"; CORPUS_FILE="corpus.jsonl"; QRELS="qrels/test.tsv" ;;
  *) echo "未知数据集：$NAME（支持 scifact / nfcorpus / hotpotqa）" >&2; exit 1 ;;
esac

python3 - "$REPO" "$CORPUS_FILE" "$QRELS" "$LIMIT_Q" "$OUT_DIR/$NAME.jsonl" <<'PY'
import json, sys
from huggingface_hub import hf_hub_download

repo, corpus_file, qrels_file, limit_q, out_path = sys.argv[1:6]
limit_q = int(limit_q)

def read_jsonl(path):
    with open(path, encoding="utf-8") as f:
        for line in f:
            line = line.strip()
            if line:
                yield json.loads(line)

corpus_path = hf_hub_download(repo_id=repo, filename=corpus_file, repo_type="dataset")
qrels_path = hf_hub_download(repo_id=repo, filename=qrels_file, repo_type="dataset")

# qrels：qid -> {docid: gain}（取 gain>0 的为相关）
qrels = {}
with open(qrels_path, encoding="utf-8") as f:
    header = f.readline()
    for line in f:
        parts = line.strip().split("\t")
        if len(parts) < 4:
            continue
        qid, _, docid, gain = parts[0], parts[1], parts[2], int(parts[3])
        if gain > 0:
            qrels.setdefault(qid, {})[docid] = gain

# 语料行：_id / text（BEIR corpus.jsonl）
docs = {}
for row in read_jsonl(corpus_path):
    docs[row["_id"]] = row.get("title", "") + "\n" + row.get("text", "")

# query 行：_id / text
n_q = 0
with open(out_path, "w", encoding="utf-8") as out:
    for row in read_jsonl(hf_hub_download(repo_id=repo, filename="queries.jsonl", repo_type="dataset")):
        qid = row["_id"]
        if qid not in qrels or n_q >= limit_q:
            continue
        rel = [docs[d] for d in qrels[qid] if d in docs]
        # kbval 以 title 为锚：把相关文本段作为独立 corpus 行、title 即其正文前 60 字符
        # ——为保唯一性，title 用 "qid:docid" 形式；query 标注相应 title 列表。
        break_out = False
        for d in qrels[qid]:
            if d not in docs:
                continue
            title = f"{qid}:{d}"
            out.write(json.dumps({"kind": "corpus", "title": title,
                                  "content": docs[d]}, ensure_ascii=False) + "\n")
        titles = [f"{qid}:{d}" for d in qrels[qid] if d in docs]
        out.write(json.dumps({"kind": "query", "query": row["text"],
                              "relevant_titles": titles}, ensure_ascii=False) + "\n")
        n_q += 1
print(f"已写出 {out_path}（{n_q} 条 query；corpus 行随 query 去重合并）")
PY

# 语料按 qid:docid 会重复（同一文档被多个 query 引用）——去重：保留首个出现的 title 行
python3 - "$OUT_DIR/$NAME.jsonl" <<'PY'
import json, sys
path = sys.argv[1]
seen, out = set(), []
for line in open(path, encoding="utf-8"):
    row = json.loads(line)
    if row.get("kind") == "corpus":
        if row["title"] in seen:
            continue
        seen.add(row["title"])
    out.append(line)
with open(path, "w", encoding="utf-8") as f:
    f.writelines(out)
print(f"去重完成：{len(out)} 行")
PY

echo "完成。评测：fac kbval eval --dataset $OUT_DIR/$NAME.jsonl --top-k 10"
