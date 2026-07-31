#!/usr/bin/env bash
#
# mas-selfcheck
# 依据 .qoder/rules/coding-rule.md 对 src/ 进行自动化自检
#
# 用法:
#   bash scripts/selfcheck.sh            # 全量（含 cargo check）
#   bash scripts/selfcheck.sh --fast     # 仅静态检查，跳过 cargo
#   bash scripts/selfcheck.sh --clippy   # 额外跑 cargo clippy
#
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../../.." && pwd)"
SRC="$ROOT/src"
FAST=0
CLIPPY=0

for arg in "$@"; do
  case "$arg" in
    --fast) FAST=1 ;;
    --clippy) CLIPPY=1 ;;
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

# fail_if_match <描述> <grep-pattern> <path...>  —— 有匹配即 FAIL
fail_if_match() {
  local desc="$1"; shift
  local hits
  hits=$(grep -rn -E "$@" 2>/dev/null || true)
  if [ -z "$hits" ]; then
    pass "$desc"
  else
    fail "$desc"
    while IFS= read -r line; do detail "$line"; done <<< "$hits"
  fi
}

# warn_if_match <描述> <grep-pattern> <path...>  —— 有匹配即 WARN
warn_if_match() {
  local desc="$1"; shift
  local hits
  hits=$(grep -rn -E "$@" 2>/dev/null || true)
  if [ -z "$hits" ]; then
    pass "$desc"
  else
    warn "$desc"
    while IFS= read -r line; do detail "$line"; done <<< "$hits"
  fi
}

printf "${B}MAS 自检报告${N}\n"
printf "项目根: ${D}%s${N}\n" "$ROOT"

# ════════════════════════════════════════════
# §1 依赖方向（红线）
# ════════════════════════════════════════════
section "§1 依赖方向"

# 注意：同时检查 crate:: 绝对路径和 super:: 相对路径，
# 防止用相对路径绕过依赖方向检查。

fail_if_match "shared 反向依赖上层 (agent/gateway/worker/cli)" \
  "use (crate::|super::)(agent|gateway|worker|cli)\b" "$SRC/shared/"

fail_if_match "叶子模块 (config/schema/trace) 互相依赖" \
  "use (crate::shared::|super::)(config|schema|trace)::" \
  "$SRC/shared/config/" "$SRC/shared/schema/" "$SRC/shared/trace/"

fail_if_match "models 依赖 db" \
  "use (crate::shared::db|super::db)\b" "$SRC/shared/models/"

fail_if_match "db 依赖具体 models" \
  "use (crate::shared::models|super::models)\b" "$SRC/shared/db/"

fail_if_match "agent 反向依赖 gateway/worker" \
  "use (crate::|super::)(gateway|worker)\b" "$SRC/agent/"

# ════════════════════════════════════════════
# §2 import 与模块可见性
# ════════════════════════════════════════════
section "§2 import 规范"

warn_if_match "跨模块多级相对路径 (super::super::)" \
  "use super::super::" "$SRC/"

# ════════════════════════════════════════════
# §4 错误处理与日志
# ════════════════════════════════════════════
section "§4 错误处理与日志"

# 非测试代码中的 unwrap/expect（排除 src/test/）
warn_if_match "非测试代码中的 .unwrap()/.expect()" \
  "\.(unwrap|expect)\(" \
  "$SRC/agent" "$SRC/gateway" "$SRC/worker" "$SRC/shared"

# 非 CLI/入口模块的 println!（排除 eprintln!；cli 和 main 允许占位输出）
warn_if_match "业务模块中的 println!（应改用 tracing）" \
  "(^|[^e])println!" \
  "$SRC/agent" "$SRC/gateway" "$SRC/worker" "$SRC/shared"

# ════════════════════════════════════════════
# §5 Entity 约定
# ════════════════════════════════════════════
section "§5 Entity 约定"

# models 中绕过 base 宏直接引 prelude（base.rs 是宏定义处，允许）
hits=$(grep -rn -E "use sea_orm::entity::prelude" "$SRC/shared/models/" --include="*.rs" 2>/dev/null | grep -v "/base.rs:" || true)
if [ -z "$hits" ]; then
  pass "models 未绕过 base 宏直接引 prelude"
else
  warn "models 绕过 base 宏直接引 prelude"
  while IFS= read -r line; do detail "$line"; done <<< "$hits"
fi

# Entity/业务代码直接用 chrono 生成时间戳（应走 base::now_millis，base.rs 实现除外）
hits=$(grep -rn -E "chrono::(Utc::now|Local::now)" \
  "$SRC/shared/models/" "$SRC/agent" "$SRC/gateway" "$SRC/worker" 2>/dev/null | grep -v "/base.rs:" || true)
if [ -z "$hits" ]; then
  pass "业务代码未直接用 chrono 生成时间戳"
else
  warn "业务代码直接用 chrono（时间戳应走 base::now_millis）"
  while IFS= read -r line; do detail "$line"; done <<< "$hits"
fi

# ════════════════════════════════════════════
# §7 配置三处同步
# ════════════════════════════════════════════
section "§7 配置同步"

CFG="$ROOT/src/shared/config/config.toml"
EX_CFG="$ROOT/src/shared/config/config.example.toml"
if [ -f "$CFG" ] && [ -f "$EX_CFG" ]; then
  # 提取所有 key（形如 `key =`），归一化后排序对比
  keys_a=$(grep -oE '^[[:space:]]*[a-zA-Z0-9_-]+[[:space:]]*=' "$CFG" | tr -d ' =' | sort)
  keys_b=$(grep -oE '^[[:space:]]*[a-zA-Z0-9_-]+[[:space:]]*=' "$EX_CFG" | tr -d ' =' | sort)
  only_a=$(comm -23 <(echo "$keys_a") <(echo "$keys_b"))
  only_b=$(comm -13 <(echo "$keys_a") <(echo "$keys_b"))
  if [ -z "$only_a" ] && [ -z "$only_b" ]; then
    pass "config.toml 与 config.example.toml 字段一致"
  else
    warn "config.toml 与 config.example.toml 字段不一致"
    [ -n "$only_a" ] && { detail "仅 config.toml 有:"; while IFS= read -r l; do detail "  + $l"; done <<< "$only_a"; }
    [ -n "$only_b" ] && { detail "仅 config.example.toml 有:"; while IFS= read -r l; do detail "  + $l"; done <<< "$only_b"; }
  fi
else
  warn "缺少 config.toml 或 config.example.toml，跳过字段对比"
fi

# ════════════════════════════════════════════
# §3 + §6 编译与 Feature 门控
# ════════════════════════════════════════════
if [ "$FAST" -eq 1 ]; then
  section "§3 编译检查（--fast 已跳过）"
  warn "已跳过 cargo check / clippy"
else
  section "§3 编译与 Feature 门控"
  cd "$ROOT"

  if cargo check 2>&1 | tail -1 | grep -q "Finished"; then
    pass "cargo check (默认 agent feature) 通过"
  else
    fail "cargo check (默认) 失败，可能存在 feature 门控问题"
    cargo check 2>&1 | grep -E "^error" | head -10 | while IFS= read -r l; do detail "$l"; done
  fi

  if cargo check --features gateway,worker 2>&1 | tail -1 | grep -q "Finished"; then
    pass "cargo check --features gateway,worker 通过"
  else
    fail "cargo check --features gateway,worker 失败"
    cargo check --features gateway,worker 2>&1 | grep -E "^error" | head -10 | while IFS= read -r l; do detail "$l"; done
  fi

  if [ "$CLIPPY" -eq 1 ]; then
    if cargo clippy --features gateway,worker -- -D warnings 2>&1 | tail -1 | grep -q "Finished"; then
      pass "cargo clippy 无警告"
    else
      warn "cargo clippy 有告警（非阻断）"
      cargo clippy --features gateway,worker 2>&1 | grep -E "^warning" | head -10 | while IFS= read -r l; do detail "$l"; done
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
