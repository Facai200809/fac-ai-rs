#!/usr/bin/env bash
#
# facai-selfcheck
# 依据 .workbuddy/rules/coding-rule.md 对「新代码」进行自动化自检
#
# 新代码定义：当前工作区中所有未合并到 origin/main 的代码
# （含已提交未推送 + 已暂存 + 未暂存 + 未追踪的新文件）
#
# 用法:
#   bash scripts/selfcheck.sh            # 全量（含 cargo check）
#   bash scripts/selfcheck.sh --fast     # 仅静态检查，跳过 cargo
#   bash scripts/selfcheck.sh --clippy   # 额外跑 cargo clippy
#   bash scripts/selfcheck.sh --all      # 强制全量检查（忽略增量）
#
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../../.." && pwd)"
SRC="$ROOT/src"
FAST=0
CLIPPY=0
ALL=0

for arg in "$@"; do
  case "$arg" in
    --fast) FAST=1 ;;
    --clippy) CLIPPY=1 ;;
    --all) ALL=1 ;;
    *) echo "未知参数: $arg"; exit 2 ;;
  esac
done

PASS=0; WARN=0; FAIL=0

if [ -t 1 ]; then
  G=$'\033[32m'; Y=$'\033[33m'; R=$'\033[31m'; B=$'\033[1m'; D=$'\033[2m'; N=$'\033[0m'
else
  G=""; Y=""; R=""; B=""; D=""; N=""
fi

header()  { printf "\n${B}═══ %s ═══${N}\n" "$1"; }
section() { printf "\n${B}── %s ──${N}\n" "$1"; }
pass()    { printf "  ${G}[PASS]${N} %s\n" "$1"; PASS=$((PASS+1)); }
warn()    { printf "  ${Y}[WARN]${N} %s\n" "$1"; WARN=$((WARN+1)); }
fail()    { printf "  ${R}[FAIL]${N} %s\n" "$1"; FAIL=$((FAIL+1)); }
detail()  { printf "        ${D}%s${N}\n" "$1"; }

# ════════════════════════════════════════════
# 确定检查范围
# ════════════════════════════════════════════
REMOTE_BASE="origin/main"

if [ "$ALL" -eq 1 ]; then
  # --all 模式：全量扫描
  SCAN_MODE="全量"
  CHANGED_RS=""
else
  # 增量模式：只看未合并到 origin/main 的新代码
  # git diff origin/main = 工作区 vs 远程（含已提交 + 已暂存 + 未暂存）
  # git ls-files --others = 未追踪的新文件
  if ! git -C "$ROOT" rev-parse --verify "$REMOTE_BASE" >/dev/null 2>&1; then
    # origin/main 不存在（首次运行 / 未 fetch）
    SCAN_MODE="全量（未找到 ${REMOTE_BASE}）"
    CHANGED_RS=""
  else
    SCAN_MODE="增量（基准: ${REMOTE_BASE}）"
    CHANGED_RS=$( {
      git -C "$ROOT" diff --name-only "$REMOTE_BASE" -- '*.rs' 2>/dev/null
      git -C "$ROOT" ls-files --others --exclude-standard -- '*.rs' 2>/dev/null
    } | sort -u || true )
  fi
fi

# 提取实际存在的 .rs 文件全路径（排除已删除的）
CHANGED_FILES=""
if [ -n "$CHANGED_RS" ]; then
  while IFS= read -r f; do
    [ -z "$f" ] && continue
    full="$ROOT/$f"
    [ -f "$full" ] || continue
    CHANGED_FILES="${CHANGED_FILES}${full}
"
  done <<< "$CHANGED_RS"
fi

CHANGED_COUNT=$(echo -n "$CHANGED_FILES" | grep -c '^' 2>/dev/null || echo 0)

printf "${B}FacAI 自检报告${N}\n"
printf "项目根: ${D}%s${N}\n" "$ROOT"
printf "检查范围: ${D}%s${N}\n" "$SCAN_MODE"
if [ "$ALL" -eq 0 ] && [ -n "$CHANGED_FILES" ]; then
  printf "待检文件: ${D}%d 个 .rs${N}\n" "$CHANGED_COUNT"
fi

# ════════════════════════════════════════════
# 核心检测函数
# ════════════════════════════════════════════

# get_files_under <dir-prefix...>  —— 输出待检文件中匹配前缀的文件列表
# 支持全量模式和增量模式
get_files_under() {
  if [ "$ALL" -eq 1 ]; then
    # --all 模式：全量遍历目录
    for prefix in "$@"; do
      find "$prefix" -name '*.rs' -type f 2>/dev/null
    done
  else
    # 增量模式：从变更列表过滤（为空时返回空，不再回退全量）
    while IFS= read -r f; do
      [ -z "$f" ] && continue
      for prefix in "$@"; do
        case "$f" in
          "$prefix"*) printf '%s\n' "$f"; break ;;
        esac
      done
    done <<< "$CHANGED_FILES"
  fi
}

# check_pattern <level> <desc> <pattern> <exclude-pattern> <dir-prefix...>
# level: FAIL | WARN | PASS
# exclude-pattern: grep -v 的排除模式（可空）
check_pattern() {
  local level="$1"; shift
  local desc="$1"; shift
  local pattern="$1"; shift
  local exclude="$1"; shift
  local files
  files=$(get_files_under "$@")

  if [ -z "$files" ]; then
    pass "${desc}（无新代码）"
    return
  fi

  local hits
  if [ -n "$exclude" ]; then
    hits=$(grep -rn -E "$pattern" $(echo "$files") 2>/dev/null | grep -v -E "$exclude" || true)
  else
    hits=$(grep -rn -E "$pattern" $(echo "$files") 2>/dev/null || true)
  fi

  if [ -z "$hits" ]; then
    pass "$desc"
  else
    # level 是大写 FAIL/WARN，函数是小写
    $(echo "$level" | tr 'A-Z' 'a-z') "$desc"
    while IFS= read -r line; do detail "$line"; done <<< "$hits"
  fi
}

# ════════════════════════════════════════════
# §1 依赖方向（红线）
# ════════════════════════════════════════════
section "§1 依赖方向"

check_pattern FAIL "shared 反向依赖上层 (agent/gateway/worker/cli)" \
  "use (crate::|super::)(agent|gateway|worker|cli)\b" "" \
  "$SRC/shared/"

# 叶子模块互相依赖：config/schema/logger/auth/policy 之间不得互相 import。
# 注意：同一叶子模块内部子模块引用合法（如 schema/chat.rs 引 schema::model_dto），
# 故按目录分别检查，仅匹配「其他叶子模块」的引用，避免把自引用误报为越界。
_LEAF_CROSS_HITS=""
_check_leaf_cross() {
  local dir="$1" self="$2" others="" files hits
  files=$(get_files_under "$dir")
  [ -z "$files" ] && return
  case "$self" in
    config)  others="schema|logger|auth|policy" ;;
    schema)  others="config|logger|auth|policy" ;;
    logger)  others="config|schema|auth|policy" ;;
    auth)    others="config|schema|logger|policy" ;;
    policy)  others="config|schema|logger|auth" ;;
  esac
  hits=$(grep -rn -E "use (crate::shared::|super::)($others)::" $(echo "$files") 2>/dev/null || true)
  [ -n "$hits" ] && _LEAF_CROSS_HITS="${_LEAF_CROSS_HITS}${hits}"$'\n'
}
_check_leaf_cross "$SRC/shared/config/"  "config"
_check_leaf_cross "$SRC/shared/schema/"  "schema"
_check_leaf_cross "$SRC/shared/logger/"  "logger"
_check_leaf_cross "$SRC/shared/auth/"    "auth"
_check_leaf_cross "$SRC/shared/policy/"  "policy"

if [ -z "$_LEAF_CROSS_HITS" ]; then
  pass "叶子模块 (config/schema/logger/auth/policy) 互相依赖"
else
  fail "叶子模块 (config/schema/logger/auth/policy) 互相依赖"
  while IFS= read -r line; do [ -n "$line" ] && detail "$line"; done <<< "$_LEAF_CROSS_HITS"
fi

check_pattern FAIL "models 依赖 db" \
  "use (crate::shared::db|super::db)\b" "" \
  "$SRC/shared/models/"

check_pattern FAIL "db 依赖具体 models" \
  "use (crate::shared::models|super::models)\b" "" \
  "$SRC/shared/db/"

check_pattern FAIL "agent 反向依赖 gateway/worker" \
  "use (crate::|super::)(gateway|worker)\b" "" \
  "$SRC/agent/"

# ════════════════════════════════════════════
# §2 import 规范
# ════════════════════════════════════════════
section "§2 import 规范"

check_pattern WARN "跨模块多级相对路径 (super::super::)" \
  "use super::super::" "" \
  "$SRC/"

# ════════════════════════════════════════════
# §3 错误处理与日志
# ════════════════════════════════════════════
section "§3 错误处理与日志"

# unwrap/expect 检查：排除注释行（///、//!、//）；
# 排除带 selfcheck:ignore-unwrap 文件标记的（静态正则/常量等「不可能失败」惯用法，
# 如 Regex::new(...).expect("内置正则")——编译期错误即编程错误，expect 恰当）
_UNWRAP_FILES=""
while IFS= read -r f; do
  [ -z "$f" ] && continue
  grep -q 'selfcheck:ignore-unwrap' "$f" 2>/dev/null && continue
  _UNWRAP_FILES="${_UNWRAP_FILES}${f}
"
done <<< "$(get_files_under "$SRC/agent/" "$SRC/gateway/" "$SRC/worker/" "$SRC/shared/")"

if [ -z "$_UNWRAP_FILES" ]; then
  pass "非测试代码中的 .unwrap()/.expect()（无新代码或已豁免）"
else
  _UNWRAP_HITS=$(grep -rn -E '\.(unwrap|expect)\(' $(echo "$_UNWRAP_FILES") 2>/dev/null \
    | grep -v -E ":[0-9]+:[[:space:]]*//" || true)
  if [ -z "$_UNWRAP_HITS" ]; then
    pass "非测试代码中的 .unwrap()/.expect()"
  else
    warn "非测试代码中的 .unwrap()/.expect()（静态构造请加 selfcheck:ignore-unwrap 标记）"
    while IFS= read -r line; do detail "$line"; done <<< "$_UNWRAP_HITS"
  fi
fi

# println! 检查：排除注释行（///、//!、//）避免 doc 注释误报；
# 排除带 selfcheck:ignore-println 文件标记的（CLI 占位输出豁免，coding-rule.md §3）
_PRINTLN_FILES=""
while IFS= read -r f; do
  [ -z "$f" ] && continue
  grep -q 'selfcheck:ignore-println' "$f" 2>/dev/null && continue
  _PRINTLN_FILES="${_PRINTLN_FILES}${f}
"
done <<< "$(get_files_under "$SRC/agent/" "$SRC/gateway/" "$SRC/worker/" "$SRC/shared/")"

if [ -z "$_PRINTLN_FILES" ]; then
  pass "业务模块中的 println!（应改用 tracing）（无新代码或已豁免）"
else
  _PRINTLN_HITS=$(grep -rn -E "(^|[^e])println!" $(echo "$_PRINTLN_FILES") 2>/dev/null \
    | grep -v -E ":[0-9]+:[[:space:]]*//" || true)
  if [ -z "$_PRINTLN_HITS" ]; then
    pass "业务模块中的 println!（应改用 tracing）"
  else
    warn "业务模块中的 println!（应改用 tracing，CLI 占位输出请加 selfcheck:ignore-println 标记）"
    while IFS= read -r line; do detail "$line"; done <<< "$_PRINTLN_HITS"
  fi
fi

# ════════════════════════════════════════════
# §4 Entity 约定
# ════════════════════════════════════════════
section "§4 Entity 约定"

check_pattern WARN "models 绕过 base 宏直接引 prelude" \
  "use sea_orm::entity::prelude" "/base\.rs:" \
  "$SRC/shared/models/"

check_pattern WARN "业务代码直接用 chrono（应走 base::now_millis）" \
  "chrono::(Utc::now|Local::now)" "/base\.rs:" \
  "$SRC/shared/models/" "$SRC/agent/" "$SRC/gateway/" "$SRC/worker/"

# ── 雪花 ID 强制新类型（ADR-015）：schema 层 id/*_id 字段禁止裸 i64/u64 ──
# SnowflakeId 序列化恒为 string（JS 无法精确表示 19 位整数），禁止回退到裸整数类型。
# FieldValue 的 Id 变体名、查询参数 page/per_page 等非 ID 语义字段不受影响；
# stream.rs 的 StreamEventEnvelope.conversation_id 为 agent 内部信封（redis channel 路由，
# ADR-015 确认不到前端），同样豁免。
check_pattern FAIL "schema 层存在裸 i64/u64 的 id 或 *_id 字段（必须用 SnowflakeId）" \
  "_id\s*:\s*(Option<)?(i64|u64)\b" "FieldValue|Pagination|page|per_page|total|stream\.rs" \
  "$SRC/shared/schema/"

# ════════════════════════════════════════════
# §测试代码规范（禁止业务源码散落测试代码）
# 依据 .workbuddy/rules/test-rule.md §1：测试代码必须归口到 src/test/ 模块树
# ════════════════════════════════════════════
section "§测试代码规范"

# 收集 src/ 下除 src/test/ 外的待检文件
NON_TEST_FILES=""
if [ "$ALL" -eq 1 ]; then
  NON_TEST_FILES=$(find "$SRC" -name '*.rs' -type f 2>/dev/null | grep -v "^$SRC/test/")
else
  while IFS= read -r f; do
    [ -z "$f" ] && continue
    case "$f" in "$SRC/test/"*) continue ;; esac
    NON_TEST_FILES="${NON_TEST_FILES}${f}
"
  done <<< "$CHANGED_FILES"
fi

if [ -z "$NON_TEST_FILES" ]; then
  pass "业务源码无散落测试代码（无新代码）"
else
  # 测试标识：#[test]、#[tokio::test]、#[xxx::test] 等测试函数标注
  # 注意 1：不检查 #[cfg(test)] 本身——它只是条件编译门控，#[cfg(test)] mod test; 这种
  # 挂载 src/test/ 模块树的入口声明是合法的，真正的测试代码由 #[test] 标注体现
  # 注意 2：**排除注释行**——文档注释里出现字面量标注（如说明「本文件无可测逻辑，
  # 测试见 src/test/unit/xxx.rs 的 #[tokio::test]」）不应被判为「散落测试代码」。
  # 判定：grep -rn 输出 `path:line:content`，content 前导空白后紧跟 `//` 即注释行；
  # 行尾注释（代码后有 `//`）不在排除范围，故不会漏掉真实标注。
  TEST_HITS=$(grep -rn -E '#\[(test|[a-z_]+::test)\]' \
    $(echo "$NON_TEST_FILES") 2>/dev/null \
    | grep -v -E '^[^:]+:[0-9]+:[[:space:]]*//' || true)
  if [ -z "$TEST_HITS" ]; then
    pass "业务源码（src/test/ 外）无散落测试代码"
  else
    fail "业务源码中发现测试代码，必须移入 src/test/ 模块树（test-rule.md §1）"
    while IFS= read -r line; do detail "$line"; done <<< "$TEST_HITS"
  fi
fi

# ════════════════════════════════════════════
# §测试覆盖度
# 检查含可测逻辑（pub fn）的业务模块是否有对应测试覆盖
# 覆盖判定：文件内联 #[cfg(test)] 或 src/test/ 下测试文件引用了该模块
# ════════════════════════════════════════════
section "§测试覆盖度"

# 全部测试文件路径（检查引用时需全量扫描，不受增量限制）
ALL_TEST_FILES=""
if [ -d "$SRC/test" ]; then
  ALL_TEST_FILES=$(find "$SRC/test" -name '*.rs' -type f 2>/dev/null | grep -v '/mod\.rs$' || true)
fi

# 测试文件内容合并索引：方式 2 的判定是「任一测试文件是否含该模块绝对路径」。
# 逐源文件 `xargs grep -rl` 会让进程数 = 源文件数 × 测试文件数（全量模式下数千次
# grep 进程，实测跑不完）；合并成单份文本后每个源文件只需 1 次 grep，语义完全等价。
_TEST_INDEX=""
if [ -n "$ALL_TEST_FILES" ]; then
  _TEST_INDEX=$(mktemp "${TMPDIR:-/tmp}/facai-test-index.XXXXXX" 2>/dev/null || true)
  if [ -n "$_TEST_INDEX" ]; then
    # 词分割是刻意的：测试文件路径均由 find 产出，不含空白字符
    cat $ALL_TEST_FILES > "$_TEST_INDEX" 2>/dev/null || true
  fi
fi

# 收集待检查的业务源码文件（排除 test/ 目录和 mod.rs 入口）
COVERAGE_SRC=""
if [ "$ALL" -eq 1 ]; then
  COVERAGE_SRC=$(find "$SRC" -name '*.rs' -type f 2>/dev/null \
    | grep -v "^$SRC/test/" | grep -v '/mod\.rs$' | sort || true)
else
  while IFS= read -r f; do
    [ -z "$f" ] && continue
    case "$f" in "$SRC/test/"*) continue ;; esac
    case "$f" in */mod.rs) continue ;; esac
    COVERAGE_SRC="${COVERAGE_SRC}${f}
"
  done <<< "$CHANGED_FILES"
fi

if [ -z "$COVERAGE_SRC" ]; then
  pass "测试覆盖度检查（无新代码）"
else
  UNCOVERED=0
  while IFS= read -r src_file; do
    [ -z "$src_file" ] && continue

    # 跳过 Entity 结构定义文件（含 DeriveEntityModel，纯结构无独立逻辑）
    grep -q 'DeriveEntityModel' "$src_file" 2>/dev/null && continue

    # 跳过不含可测逻辑的文件（无 pub fn）
    grep -qE 'pub (\(crate\) )?(async )?fn ' "$src_file" 2>/dev/null || continue

    # 跳过标记了 // selfcheck:ignore-coverage 的文件
    grep -q 'selfcheck:ignore-coverage' "$src_file" 2>/dev/null && continue

    has_cov=0

    # 方式1：文件内含内联测试（#[cfg(test)]）
    grep -q '#\[cfg(test)\]' "$src_file" 2>/dev/null && has_cov=1

    # 方式2：src/test/ 下测试文件引用了该模块路径（精确）
    if [ "$has_cov" -eq 0 ] && [ -n "$ALL_TEST_FILES" ]; then
      rel="${src_file#$SRC/}"
      mod_path="crate::$(echo "$rel" | sed 's|/|::|g; s|\.rs$||')"
      # ⚠️ 此处 MUST 对**文件**做 `grep -c ... >/dev/null`，不能用管道 + `grep -q`：
      # 本脚本首行是 `set -uo pipefail`，`grep -q` 命中首行即退出 → 上游收到 SIGPIPE
      # 退出（141）→ 整条管道退出码非 0 → if 恒判假 → 方式 2 永久失效、覆盖度检查
      # 静默退化为只认方式 1 / 2b。改读合并索引（无管道）后该风险从根上消除。
      if [ -n "$_TEST_INDEX" ] && grep -cF "$mod_path" "$_TEST_INDEX" >/dev/null 2>&1; then
        has_cov=1
      fi

      # 方式2b：re-export 识别——测试文件同时含「父模块前缀引用」与「文件名 PascalCase 符号」
      # 例：hook/doom_loop.rs 的测试经 crate::agent::hook::DoomLoopHook 引用（mod.rs re-export），
      # 精确 mod_path（crate::agent::hook::doom_loop）不出现，但父前缀 + 符号同时命中。
      if [ "$has_cov" -eq 0 ]; then
        _base="$(basename "$rel" .rs)"
        _symbol=$(printf '%s' "$_base" | awk -F_ '{for(i=1;i<=NF;i++){s=$i; printf "%s%s", toupper(substr(s,1,1)), substr(s,2)}}')
        _dir="${rel%/*}"
        if [ "$_dir" != "$rel" ]; then
          _parent="crate::$(echo "$_dir" | sed 's|/|::|g')::"
          while IFS= read -r tf; do
            [ -z "$tf" ] && continue
            if grep -qF "$_parent" "$tf" 2>/dev/null && grep -qF "$_symbol" "$tf" 2>/dev/null; then
              has_cov=1
              break
            fi
          done <<< "$ALL_TEST_FILES"
        fi
      fi
    fi

    if [ "$has_cov" -eq 0 ]; then
      rel_show="${src_file#$ROOT/}"
      warn "$(basename "$src_file") 含可测逻辑（pub fn）但缺少测试覆盖"
      detail "$rel_show"
      detail "建议：在 src/test/unit/ 新增对应测试，或在该文件末尾内联 #[cfg(test)] mod tests"
      UNCOVERED=$((UNCOVERED + 1))
    fi
  done <<< "$COVERAGE_SRC"

  if [ "$UNCOVERED" -eq 0 ]; then
    pass "待检业务模块均有测试覆盖"
  fi
fi

# 覆盖度检查结束，清理测试内容合并索引
if [ -n "$_TEST_INDEX" ] && [ -f "$_TEST_INDEX" ]; then
  rm -f "$_TEST_INDEX"
fi

# ════════════════════════════════════════════
# §10 Agent 运行时边界（coding-rule.md §10，plan 04 引入）
# 红线承载点为固定文件，全量检查（不受增量限制，防止回归）
# ════════════════════════════════════════════
section "§10 Agent 运行时边界"

_LOOP_FILE="$SRC/agent/loop_engine.rs"
_HOOK_TRAIT="$SRC/agent/hook/trait.rs"

if [ -f "$_LOOP_FILE" ]; then
  # §10.1 / §10.5：运行时主路径写入口唯一（应无散落 save_msg/update_status/save_tool_execution）
  _LOOP_WRITE_HITS=$(grep -nE '\.save_msg\(|\.update_status\(|\.save_tool_execution\(' "$_LOOP_FILE" 2>/dev/null || true)
  if [ -z "$_LOOP_WRITE_HITS" ]; then
    pass "运行时主路径无散落写入口（§10.1，仅 checkpoint 可写）"
  else
    fail "运行时主路径发现散落写入口（§10.1 红线，必须经 checkpoint() 唯一入口）"
    while IFS= read -r line; do detail "$line"; done <<< "$_LOOP_WRITE_HITS"
  fi

  # §10.1 正向：唯一写入口 checkpoint() 必须存在
  if grep -q '\.checkpoint(' "$_LOOP_FILE" 2>/dev/null; then
    pass "运行时主路径存在 checkpoint() 唯一写入口（§10.1）"
  else
    fail "运行时主路径缺少 checkpoint() 唯一写入口（§10.1）"
  fi

  # §10.4：推理相位注入必须接线（before/after_inference）
  if grep -q 'run_before_inference' "$_LOOP_FILE" && grep -q 'run_after_inference' "$_LOOP_FILE"; then
    pass "推理相位注入已接线（§10.4：run_before/after_inference）"
  else
    fail "推理相位注入未接线（§10.4：缺少 run_before/after_inference 调用）"
  fi
fi

# §10.3 / §10.4 契约符号完整性：HookDecision 变体与相位点不得被误删（防回归）
if [ -f "$_HOOK_TRAIT" ]; then
  _MISSING_SYMBOLS=""
  for _sym in Suspend SetResult BeforeInference AfterInference; do
    grep -q "$_sym" "$_HOOK_TRAIT" 2>/dev/null || _MISSING_SYMBOLS="${_MISSING_SYMBOLS}${_sym} "
  done
  if [ -z "$_MISSING_SYMBOLS" ]; then
    pass "Hook 契约符号完整（Suspend/SetResult/Before/AfterInference）"
  else
    fail "Hook 契约符号缺失：${_MISSING_SYMBOLS}（§10.3/§10.4 契约回归）"
    detail "检查 src/agent/hook/trait.rs 是否误删了 HookDecision 变体或 HookPoint 相位"
  fi
fi

# ════════════════════════════════════════════
# §行为契约同步
# 检测涉及行为契约的源码变更是否已同步到 spec/
# 契约映射：models/db → database, schema/handler → api, middleware/auth → auth, migration → migration
# ════════════════════════════════════════════
section "§行为契约同步"

# spec 目录存在性
if [ ! -d "$ROOT/spec" ] || [ -z "$(find "$ROOT/spec" -name '*.md' -type f 2>/dev/null)" ]; then
  warn "项目缺少 spec/ 行为契约目录或文件"
  detail "建议：创建 spec/ 目录并编写行为契约（参考 spec/README.md）"
elif [ "$ALL" -eq 1 ]; then
  pass "行为契约同步检查（全量模式跳过增量比对）"
elif [ -z "$CHANGED_FILES" ]; then
  pass "行为契约同步检查（无新代码）"
else
  _contract_touched=0

  # ── 内容级判定（优先）：新增表名 / 迁移名必须已出现在对应 spec ──
  # 修复「spec 在更早提交已同步 → diff 基判定误报 WARN」问题：
  # 从变更源码提取契约标识符（表名 / 迁移名），逐个 grep spec 文件确认已收录。
  # 确定性缺失（表名 / 迁移名未登记）自动修补进 spec 清单（ADR-003），修补失败才报 WARN。

  # patch_spec_before <spec文件> <锚点正则> <待插入行>
  # 在首个锚点匹配行之前插入一行（幂等：行已存在则跳过；锚点缺失返回失败）。
  patch_spec_before() {
    local spec_file="$1" anchor="$2" insert="$3"
    [ -f "$spec_file" ] || return 1
    grep -qF "$insert" "$spec_file" 2>/dev/null && return 0   # 幂等：已存在
    grep -qE "$anchor" "$spec_file" 2>/dev/null || return 1   # 锚点缺失
    awk -v ins="$insert" -v anc="$anchor" '
      !done && $0 ~ anc { print ins; print ""; done=1 }
      { print }
    ' "$spec_file" > "$spec_file.tmp" && mv "$spec_file.tmp" "$spec_file"
  }

  # auto_patch_contract <spec文件> <来源rs文件> <标识符> <类型: root|tenant|migration>
  # 返回 0=已自动修补  1=无法自动修补（保持 WARN）
  auto_patch_contract() {
    local spec_file="$1" src_file="$2" id="$3" kind="$4"
    local mod anchor insert type_label version
    case "$kind" in
      root|tenant)
        mod="$(basename "$src_file" .rs)"
        type_label="根实体"; [ "$kind" = "tenant" ] && type_label="多租户"
        case "$mod" in
          system) anchor="^### chat 模块" ;;
          chat)   anchor="^### agent 模块" ;;
          agent)  anchor="^### memory 模块" ;;
          memory) anchor="^## 6\\. 索引约定" ;;
          *) return 1 ;;   # 未知模块小节，不自动修补
        esac
        insert="| \`${id}\` | ${type_label} | 业务字段待补充（自动修补） |"
        ;;
      migration)
        version=$(printf '%s' "$id" | sed -E 's/^([a-z0-9]+_[0-9]+)_.*/\1/')
        [ -z "$version" ] && return 1
        anchor="^### 初始迁移"
        insert="| ${version} | \`${id}.rs\` | 增量：待补充契约描述（自动修补） |"
        ;;
      *) return 1 ;;
    esac
    patch_spec_before "$spec_file" "$anchor" "$insert"
  }

  check_contract_content() {
    local desc="$1" spec_file="$2" prefix="$3"
    local files pairs=""
    files=$(get_files_under "$prefix")
    [ -z "$files" ] && return
    _contract_touched=1
    while IFS= read -r f; do
      [ -z "$f" ] && continue
      grep -q 'selfcheck:ignore-contract' "$f" 2>/dev/null && continue
      case "$f" in
        "$SRC/shared/models/"*)
          while IFS= read -r m; do
            [ -z "$m" ] && continue
            pairs="${pairs}${f}|${m}
"
          done <<< "$(grep -oE 'entity_base!\s*\(\"[a-z0-9_]+\"' "$f" 2>/dev/null | sed -E 's/.*\"([a-z0-9_]+)\"/\1|root/'; grep -oE 'entity_base_with_tenant!\s*\(\"[a-z0-9_]+\"' "$f" 2>/dev/null | sed -E 's/.*\"([a-z0-9_]+)\"/\1|tenant/')"
          ;;
        "$SRC/migration/"*)
          [ "$(basename "$f")" = "mod.rs" ] && continue
          pairs="${pairs}${f}|$(basename "$f" .rs)|migration
"
          ;;
      esac
    done <<< "$files"
    [ -z "$pairs" ] && return
    local missing="" patched=0
    while IFS= read -r pair; do
      [ -z "$pair" ] && continue
      local src_file="${pair%%|*}"
      local rest="${pair#*|}"
      local id="${rest%%|*}"
      local kind="${rest##*|}"
      grep -qF "$id" "$spec_file" 2>/dev/null && continue   # 已收录
      if auto_patch_contract "$spec_file" "$src_file" "$id" "$kind"; then
        patched=$((patched+1))
      else
        missing="${missing}${id} "
      fi
    done <<< "$pairs"
    if [ -z "$missing" ]; then
      if [ "$patched" -gt 0 ]; then
        pass "$desc — 契约已同步（自动修补 ${patched} 项）"
        detail "已登记新增标识符至 $(basename "$spec_file")，占位描述请人工补充（或调用 /facai-contract）"
      else
        pass "$desc — 契约已同步"
      fi
    else
      warn "$desc — spec 未包含新增标识符且无法自动修补：${missing}"
      detail "请调用 /facai-contract 技能更新 $(basename "$spec_file")"
    fi
  }

  check_contract_content "数据库表结构（models）" "$ROOT/spec/database-contract.md" "$SRC/shared/models/"
  check_contract_content "迁移脚本（migration）" "$ROOT/spec/migration-contract.md" "$SRC/migration/"

  # ── diff 基判定（兜底）：其余契约类型（db/schema/handler/router/error/middleware/auth）──
  # 用法: check_contract_sync <源码路径前缀> <spec文件名> <描述>
  check_contract_sync() {
    local src_prefix="$1" spec_name="$2" desc="$3"
    local src_changed=0 has_unignored=0
    while IFS= read -r f; do
      [ -z "$f" ] && continue
      case "$f" in "$src_prefix"*)
        src_changed=1
        # 该文件是否未标记 // selfcheck:ignore-contract
        grep -q 'selfcheck:ignore-contract' "$f" 2>/dev/null || has_unignored=1
        ;;
      esac
    done <<< "$CHANGED_FILES"
    [ "$src_changed" -eq 0 ] && return
    [ "$has_unignored" -eq 0 ] && return  # 全部标记了 ignore-contract，跳过
    _contract_touched=1
    local spec_rel="spec/$spec_name"
    if git -C "$ROOT" diff --name-only "$REMOTE_BASE" -- "$spec_rel" 2>/dev/null | grep -q . || \
       git -C "$ROOT" ls-files --others --exclude-standard -- "$spec_rel" 2>/dev/null | grep -q .; then
      pass "$desc — 契约已同步"
    else
      warn "$desc — 源码有变更，spec 可能未同步"
      detail "行为变化需语义判断，请调用 /facai-contract 技能更新 spec/$spec_name"
    fi
  }

  check_contract_sync "$SRC/shared/db/"       "database-contract.md" "查询层/操作层（db）"
  check_contract_sync "$SRC/shared/schema/"   "api-contract.md"      "DTO/请求响应（schema）"
  check_contract_sync "$SRC/gateway/handler/" "api-contract.md"      "API 端点（handler）"
  check_contract_sync "$SRC/gateway/router.rs" "api-contract.md"  "路由注册（router）"
  check_contract_sync "$SRC/gateway/error.rs" "api-contract.md"      "错误码（error）"
  check_contract_sync "$SRC/gateway/middleware/" "auth-contract.md"  "认证中间件（middleware）"
  check_contract_sync "$SRC/shared/auth/"    "auth-contract.md"     "密码/认证逻辑（auth）"
  check_contract_sync "$SRC/agent/"         "agent-contract.md"    "agent 运行时（agent）"

  [ "$_contract_touched" -eq 0 ] && pass "行为契约同步检查（无契约相关变更）"
fi

# ════════════════════════════════════════════
# §9 编译检查
# ════════════════════════════════════════════
if [ "$FAST" -eq 1 ]; then
  section "§9 编译检查（--fast 已跳过）"
  warn "已跳过 cargo check / clippy"
else
  section "§9 编译检查"
  cd "$ROOT"

  if cargo check 2>&1 | tail -1 | grep -q "Finished"; then
    pass "cargo check 通过"
  else
    fail "cargo check 失败"
    cargo check 2>&1 | grep -E "^error" | head -10 | while IFS= read -r l; do detail "$l"; done
  fi

  if [ "$CLIPPY" -eq 1 ]; then
    if cargo clippy -- -D warnings 2>&1 | tail -1 | grep -q "Finished"; then
      pass "cargo clippy 无警告"
    else
      warn "cargo clippy 有告警（非阻断）"
      cargo clippy 2>&1 | grep -E "^warning" | head -10 | while IFS= read -r l; do detail "$l"; done
    fi
  fi
fi

# ════════════════════════════════════════════
# 汇总
# ════════════════════════════════════════════
header "汇总"
printf "  ${G}PASS: %d${N}   ${Y}WARN: %d${N}   ${R}FAIL: %d${N}\n\n" "$PASS" "$WARN" "$FAIL"

if [ "$FAIL" -gt 0 ]; then
  printf "${R}结果: 未通过 —— 请修复上述 FAIL 项${N}\n"
  exit 1
elif [ "$WARN" -gt 0 ]; then
  printf "${Y}结果: 已通过（有 %d 项 WARN，建议人工确认）${N}\n" "$WARN"
  exit 0
else
  printf "${G}结果: 全部通过${N}\n"
  exit 0
fi
