#!/usr/bin/env bash
# =============================================================================
# FacAI 生产部署脚本
#
# 管理 gateway / worker 两个独立进程（nohup + PID 文件），并保证沙箱依赖
# （Deno / uv / Python venv + 预装白名单库）就绪。
#
# 为什么不用 `fac serve`：serve 单进程串行启动，先跑 gateway（阻塞）导致
# worker 起不来（见 cli/mod.rs 已废弃注释）。生产用本脚本分别拉起两个进程，
# PID 写入 deploy/run/*.pid，下次按 PID 回收旧进程。
#
# 使用（在仓库根目录执行）：
#   bash scripts/deploy.sh deploy    # 全流程：装环境 → 编译 → 停旧 → 启新
#   bash scripts/deploy.sh install-env  # 仅校验/安装 Deno+uv+venv 白名单库
#   bash scripts/deploy.sh build     # 仅编译 release
#   bash scripts/deploy.sh stop      # 停旧进程（按 PID）
#   bash scripts/deploy.sh start     # 启新进程
#   bash scripts/deploy.sh status    # 查看进程状态
#   bash scripts/deploy.sh restart   # stop + start
#
# 配置项（可用环境变量覆盖默认值）：
#   FACAI_RELEASE_LEVEL  cargo 编译级别，默认 release
#   DEPLOY_GATEWAY_HOST  网关监听地址，默认取 deploy/config.toml
#   FACAI_CONFIG         生产配置路径，默认 ${DEPLOY_DIR}/config.toml
# =============================================================================
set -euo pipefail

# ────────────────────────────── 路径常量 ──────────────────────────────
REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DEPLOY_DIR="${REPO_ROOT}/deploy"
RUN_DIR="${DEPLOY_DIR}/run"
LOG_DIR="${DEPLOY_DIR}/logs"
CONFIG_PATH="${FACAI_CONFIG:-${DEPLOY_DIR}/config.toml}"
BIN_PATH="${REPO_ROOT}/target/release/fac_ai"

# 沙箱依赖安装位置（版本自管理，便于多版本并存在同一服务器）
DENO_DIR="${HOME}/.facai/bin"
UV_BIN="${HOME}/.facai/bin/uv"
VENV_DIR="${HOME}/.facai/venvs/facai-py"

# Python venv 预装白名单库（与 ADR-041 / config python-path 语义一致）
#
# 同时服务两条通道：`run_python_script`（直接 spawn 该 venv 的 python）与
# `run_skill_script` 的 `.py` 脚本（`uv run` 经 VIRTUAL_ENV 指向同一 venv，见 start_one）。
# 改动本清单时必须同步 src/shared/policy/python.rs::PY_PREINSTALL_TABLE（提示词来源）。
PY_WHITELIST_PKGS="pandas numpy openpyxl python-docx pypdf requests jinja2 matplotlib pillow python-pptx lxml XlsxWriter pydantic et-xmlfile"

# deno-allowlist / config 中引用的 deno 路径；部署后写回配置用的占位
DENO_PATH="${DENO_DIR}/deno"

# ────────────────────────────── 工具函数 ──────────────────────────────
info()  { echo -e "\033[0;32m[deploy]\033[0m $*"; }
warn()  { echo -e "\033[0;33m[deploy][warn]\033[0m $*" >&2; }
err()   { echo -e "\033[0;31m[deploy][error]\033[0m $*" >&2; exit 1; }

ensure_dirs() {
    mkdir -p "${RUN_DIR}" "${LOG_DIR}" "${DEPLOY_DIR}" "${DENO_DIR}" "${VENV_DIR}"
}

# 检查给定命令是否存在（任一缺失则报错并退出）；存在则输出 0
need_cmd() {
    command -v "$1" >/dev/null 2>&1 || err "缺少命令: $1，请手动安装或先运行 install-env"
}

# ────────────────────────────── 环境安装 ──────────────────────────────
install_deno() {
    if [ -x "${DENO_PATH}" ]; then
        info "Deno 已安装: ${DENO_PATH} ($("${DENO_PATH}" --version 2>/dev/null | head -1))"
        return 0
    fi
    info "未检测到 Deno，开始下载安装到 ${DENO_DIR} ..."
    # 优先用官方 install.sh（安装到 ~/.deno/bin）；成功后再软链到统一管理目录
    if ! curl -fsSL https://deno.land/install.sh | sh; then
        err "Deno 安装失败（官方 install.sh）。请手动访问 https://deno.land 安装到 ${DENO_DIR}/deno"
    fi
    # 软链到统一管理目录，便于多账号/路径一致
    if [ -f "${HOME}/.deno/bin/deno" ]; then
        mkdir -p "${DENO_DIR}"
        ln -sf "${HOME}/.deno/bin/deno" "${DENO_PATH}"
    fi
    command -v deno >/dev/null 2>&1 || warn "deno 未加入 PATH，脚本内用绝对路径 ${DENO_PATH} 调用"
    info "Deno 安装完成: ${DENO_PATH} ($("${DENO_PATH}" --version 2>/dev/null | head -1))"
}

install_uv() {
    if [ -x "${UV_BIN}" ]; then
        info "uv 已安装: ${UV_BIN}"
        return 0
    fi
    if command -v uv >/dev/null 2>&1; then
        # uv 已在 PATH（如 /root/.local/bin/uv）但不在统一目录：改用真实路径
        UV_BIN="$(command -v uv)"
        info "uv 已安装（PATH）: ${UV_BIN}"
        return 0
    fi
    info "未检测到 uv，开始安装（官方 install.sh，装到 ${HOME}/.local/bin） ..."
    if ! curl -LsSf https://astral.sh/uv/install.sh | sh; then
        err "uv 安装失败（官方 install.sh）。请手动安装 https://docs.astral.sh/uv/"
    fi
    command -v uv >/dev/null 2>&1 || {
        export PATH="${HOME}/.local/bin:${PATH}"
        command -v uv >/dev/null 2>&1 || err "uv 安装后仍不可用"
    }
    UV_BIN="$(command -v uv)"
    info "uv 安装完成: ${UV_BIN}"
}

# 包名 → 顶层导入名（两者不一致的包在此登记；未登记时取包名首个 '-' 前的片段）
#
# 存在的意义：白名单完整性检查用 `import <名>` 判断，包名与导入名不一致的包
# （pillow→PIL、python-pptx→pptx、XlsxWriter→xlsxwriter …）若不登记，检查恒失败，
# 每次 install-env 都会重装一遍白名单库。
py_import_name() {
    case "$1" in
        pillow)      echo "PIL" ;;
        python-docx) echo "docx" ;;
        python-pptx) echo "pptx" ;;
        XlsxWriter)  echo "xlsxwriter" ;;
        et-xmlfile)  echo "et_xmlfile" ;;
        *)           echo "${1%%-*}" ;;
    esac
}

setup_venv() {
    # 创建 venv（幂等：已存在则跳过，仅确保 python 可执行）
    if [ ! -x "${VENV_DIR}/bin/python" ]; then
        info "创建 Python venv: ${VENV_DIR} ..."
        "${UV_BIN}" venv "${VENV_DIR}" || err "uv venv 创建失败: ${VENV_DIR}"
    fi
    # 校验白名单库完整；缺失则重装（uv pip 幂等，未缺失时不走网络）
    info "校验 venv 白名单库并（按需）预装: ${PY_WHITELIST_PKGS}"
    local missing=""
    for pkg in ${PY_WHITELIST_PKGS}; do
        # 仅检查顶层导入名是否可解析（-c 无 pip 依赖，避免误把缺传递依赖当缺失）
        if ! "${VENV_DIR}/bin/python" -c "import $(py_import_name "${pkg}")" >/dev/null 2>&1; then
            missing="${missing} ${pkg}"
        fi
    done
    if [ -n "${missing}" ]; then
        info "安装缺失白名单库:${missing}"
        "${UV_BIN}" pip install --python "${VENV_DIR}/bin/python" ${missing} \
            || err "白名单库安装失败:${missing}"
    else
        info "白名单库已全部就位（跳过安装）"
    fi
}

# ────────────────────────────── 编译 ──────────────────────────────
build() {
    info "编译 release 二进制（首次较慢，后续增量） ..."
    need_cmd cargo
    (
        cd "${REPO_ROOT}"
        cargo build --release
    ) || err "cargo build --release 失败"
    [ -x "${BIN_PATH}" ] || err "编译产物未生成: ${BIN_PATH}"
    info "编译完成: ${BIN_PATH}"
    # 清空 target 构建缓存，仅保留发布二进制，最大化释放磁盘（远程服务器空间告急）
    clean_target_keep_binary
}

# 清空 target 目录，仅保留 release/fac_ai 二进制（start/deploy 运行只需此文件）
clean_target_keep_binary() {
    local tmp_bin="${REPO_ROOT}/.facai_bin.tmp"
    # 二进制先挪到 repo 根临时位，再整体清空 target 后放回 release/
    mv "${BIN_PATH}" "${tmp_bin}" || err "暂存二进制失败: ${BIN_PATH}"
    rm -rf "${REPO_ROOT}/target"
    mkdir -p "$(dirname "${BIN_PATH}")"
    mv "${tmp_bin}" "${BIN_PATH}" || err "还原二进制失败，请手动从 ${tmp_bin} 恢复"
    info "已清空 target 构建缓存，仅保留发布二进制: ${BIN_PATH}"
}

# ────────────────────────────── 配置准备 ──────────────────────────────

# 读取配置中某字段的当前值（已去引号与空格）；字段不存在则输出空串
config_value() {
    local key="$1"
    local line
    line="$(grep -m1 "^${key} = " "${CONFIG_PATH}" 2>/dev/null || true)"
    if [ -z "${line}" ]; then
        return 0
    fi
    printf '%s' "${line#*=}" | tr -d ' "'
}

# 判断某沙箱路径字段是否需要补齐；返回 0 = 需要，1 = 无需改动
#   - 整行缺失        → 需要
#   - 仍是模板裸名     → 需要
#   - 已自定义（如绝对路径）→ 不需要，绝不覆盖管理员的定制
sandbox_path_needs_fix() {
    local key="$1"
    local template="$2"
    local cur
    cur="$(config_value "${key}")"
    if [ -z "${cur}" ]; then
        return 0
    fi
    if [ "${cur}" = "${template}" ]; then
        return 0
    fi
    return 1
}

# 在首个匹配 anchor（awk 正则）的行之后插入一行；无匹配则返回 1 且不改动文件
#
# 注意：anchor 与插入内容一律经 ENVIRON 传入 —— awk 的 -v 赋值会解释反斜杠转义
# 序列，`^\[agent\]$` 这类正则会被吃坏（gawk 把 `\[` 当普通 `[`），导致锚点失配。
insert_after() {
    local anchor="$1"
    local line="$2"
    local tmp
    tmp="$(mktemp)"
    if ! ANCHOR="${anchor}" LINE="${line}" awk \
        '$0 ~ ENVIRON["ANCHOR"] && !done { print $0; print ENVIRON["LINE"]; done = 1; next } { print }
         END { if (!done) exit 1 }' \
        "${CONFIG_PATH}" > "${tmp}"; then
        rm -f "${tmp}"
        return 1
    fi
    mv "${tmp}" "${CONFIG_PATH}"
}

# 幂等补齐 [agent] 段的沙箱二进制路径
#
# 为什么不能只在「生成配置」那一次注入：ADR-041 引入 python-path 时，既有部署的
# config.toml 早已存在，旧版 prepare_config 见文件已存在即 return，新字段永远补不
# 进去 —— 线上因此静默回落到 serde 默认值裸名 "python"，run_python_script 全部
# spawn 失败（探测表只找 .../python，Linux 上通常只有 python3）。
# deno 没暴露同一问题纯属侥幸：探测表恰好含 ~/.deno/bin/deno。
ensure_sandbox_path() {
    local key="$1"
    local value="$2"
    local template="$3"
    local cur
    cur="$(config_value "${key}")"

    if [ -z "${cur}" ]; then
        info "补齐缺失字段: ${key} = \"${value}\""
        if [ -n "$(config_value "deno-path")" ]; then
            insert_after '^deno-path = ' "${key} = \"${value}\"" \
                || err "在 deno-path 之后插入 ${key} 失败"
        else
            insert_after '^\[agent\]$' "${key} = \"${value}\"" \
                || err "在 [agent] 段内插入 ${key} 失败"
        fi
    elif [ "${cur}" = "${template}" ]; then
        info "修正模板默认值: ${key} \"${template}\" → \"${value}\""
        sed -i.bak "s|^${key} = .*|${key} = \"${value}\"|" "${CONFIG_PATH}"
        rm -f "${CONFIG_PATH}.bak"
    else
        info "保留既有自定义值: ${key} = \"${cur}\""
    fi
}

prepare_config() {
    if [ ! -f "${CONFIG_PATH}" ]; then
        local example="${REPO_ROOT}/src/shared/config/config.example.toml"
        [ -f "${example}" ] || err "config 模板缺失: ${example}"
        info "生成生产配置: ${CONFIG_PATH}（基于 config.example.toml）"
        cp "${example}" "${CONFIG_PATH}"
        warn "已生成 ${CONFIG_PATH}，请务必编辑填入：数据库/Redis/密码、JWT 密钥、LLM 公钥等生产值，再运行 start"
    else
        info "生产配置已存在: ${CONFIG_PATH}（逐字段校验沙箱路径）"
    fi

    # 无论新建还是既有，都幂等补齐沙箱路径 —— 这正是旧版漏配 python-path 的破口。
    # 仅在确有改动时备份，避免每次 start 都堆一个 .bak。
    if sandbox_path_needs_fix "deno-path" "deno" \
        || sandbox_path_needs_fix "python-path" "python"; then
        local backup="${CONFIG_PATH}.bak.$(date +%Y%m%d-%H%M%S)"
        cp -a "${CONFIG_PATH}" "${backup}"
        info "改动前备份 → ${backup}"
    fi
    ensure_sandbox_path "deno-path" "${DENO_PATH}" "deno"
    ensure_sandbox_path "python-path" "${VENV_DIR}/bin/python" "python"
}

# ────────────────────────────── 进程管理 ──────────────────────────────
stop_one() {
    local name="$1"
    local pidfile="${RUN_DIR}/${name}.pid"
    if [ ! -f "${pidfile}" ]; then
        info "${name} 无 PID 文件（${pidfile}），视为未运行"
        return 0
    fi
    local pid
    pid="$(cat "${pidfile}" 2>/dev/null || echo "")"
    if [ -z "${pid}" ] || ! kill -0 "${pid}" 2>/dev/null; then
        warn "${name} PID=${pid:-空} 已不存在，清理 PID 文件"
        rm -f "${pidfile}"
        return 0
    fi
    info "停止 ${name}（PID=${pid}）..."
    kill "${pid}" 2>/dev/null || true
    # 优雅终止等待，超时强杀
    local waited=0
    while kill -0 "${pid}" 2>/dev/null; do
        if [ "${waited}" -ge 15 ]; then
            warn "${name} 15s 内未优雅退出，强制 kill -9"
            kill -9 "${pid}" 2>/dev/null || true
            break
        fi
        sleep 1
        waited=$((waited + 1))
    done
    rm -f "${pidfile}"
    info "${name} 已停止"
}

stop() {
    stop_one gateway
    stop_one worker
}

start_one() {
    local name="$1"
    local pidfile="${RUN_DIR}/${name}.pid"
    local logfile="${LOG_DIR}/${name}.log"

    # 若已有存活进程，先停（幂等 start）
    if [ -f "${pidfile}" ]; then
        stop_one "${name}"
    fi

    info "启动 ${name} ..."
    # nohup + 后台；PID 落盘；stdout/stderr 均入日志
    # 注意：FACAI_CONFIG 强制指向 deploy/config.toml，避免二进制读到源码树内配置
    # 运行时环境（PATH / VIRTUAL_ENV）在 start() 内统一 export，由子进程继承。
    (
        cd "${REPO_ROOT}"
        FACAI_CONFIG="${CONFIG_PATH}" nohup "${BIN_PATH}" "${name}" \
            >> "${logfile}" 2>&1 &
        echo $! > "${pidfile}"
    )
    info "${name} 已启动（PID=$(cat "${pidfile}")，日志: ${logfile}）"
}

start() {
    [ -x "${BIN_PATH}" ] || err "二进制不存在: ${BIN_PATH}，请先 build"
    prepare_config
    [ -f "${CONFIG_PATH}" ] || err "生产配置不存在: ${CONFIG_PATH}，请先准备 deploy/config.toml"
    # 统一运行时环境（gateway / worker 共用，nohup 子进程继承）：
    # - PATH 补 ~/.local/bin（uv 安装位置）与 DENO_DIR：非交互 shell 的 PATH 常不含它们，
    #   否则 run_skill_script 的 `uv` 直接 ENOENT（2026-10-27 线上重启踩坑）
    # - VIRTUAL_ENV 指向预装 venv：`run_skill_script` 的 .py 走 `uv run`，uv 据此选中
    #   该 venv，使技能脚本与 `run_python_script` 共用 ADR-041 白名单库（ADR-035）
    export PATH="${HOME}/.local/bin:${DENO_DIR}:${PATH}"
    if [ -x "${VENV_DIR}/bin/python" ]; then
        export VIRTUAL_ENV="${VENV_DIR}"
    else
        warn "venv 未就绪（${VENV_DIR}），技能 .py 将回落到裸 Python；建议先执行 install-env"
    fi
    start_one gateway
    start_one worker
}

status() {
    for name in gateway worker; do
        local pidfile="${RUN_DIR}/${name}.pid"
        if [ -f "${pidfile}" ] && kill -0 "$(cat "${pidfile}")" 2>/dev/null; then
            echo "[deploy] ${name}: 运行中 PID=$(cat "${pidfile}")"
        else
            echo "[deploy] ${name}: 未运行"
        fi
    done
}

# ────────────────────────────── 入口 ──────────────────────────────
CMD="${1:-deploy}"
ensure_dirs

case "${CMD}" in
    install-env)
        install_deno
        install_uv
        setup_venv
        # 校验产物版本供日志/人工确认
        info "环境就绪："
        info "  Deno  → ${DENO_PATH}"
        info "  uv    → ${UV_BIN}"
        info "  venv  → ${VENV_DIR}/bin/python"
        ;;
    build)
        build
        ;;
    stop)
        stop
        ;;
    start)
        start
        ;;
    status)
        status
        ;;
    restart)
        stop
        start
        ;;
    deploy)
        info "════ 开始全流程部署 ════"
        install_deno
        install_uv
        setup_venv
        build
        stop
        start
        status
        info "════ 部署完成 ════"
        info "网关 => 详见 deploy/config.toml 的 [gateway] 监听地址；"
        info "日志 => deploy/logs/{gateway,worker}.log；PID => deploy/run/*.pid"
        echo ""
        warn "首次部署：deploy/config.toml 已自动生成，请编辑填入数据库/Redis/JWT/LLM 密钥，再执行 'bash scripts/deploy.sh restart' 生效。"
        ;;
    *)
        err "未知子命令: ${CMD}（可用: deploy | install-env | build | stop | start | restart | status）"
        ;;
esac