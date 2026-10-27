# ADR-041：run_python_script 虚拟环境沙箱工具

> **状态**：Accepted
> **日期**：2026-09-09
> **取代**：（无）
> **被取代**：（无）
> **关联决策**：ADR-038（run_script 改按 file_path 执行）、ADR-035（Skill 捆绑脚本可信执行工具）

---

## 背景与问题

- 现有底座已提供 Deno 沙箱脚本工具 `run_script_by_deno`（ADR-038 决策的按 file_path 执行模式），覆盖 TS/JS 脚本场景。
- 但有相当比例的 AI 工作流与结构化输出任务更依赖 Python 生态（数据处理、文档/表格/PDF 操作），agent 在构建此类产物时尚缺一个**可用的 Python 脚本运行能力**。
- 本决策场景是**面向通用任务的 Python 执行**，不涉足智能体/编程范式（如 code interpreter REPL、对话式编码、交互式调试、包安装驱动），因此**不需要 VM/容器级隔离**；沿袭项目既有 `run_script` 的权限模型即可。

## 决策

新增 `run_python_script` 工具，沙箱选型为 **uv 管理的 Python 虚拟环境（venv）+ 预装白名单库**，权限模型完全对齐现有 Deno 工具的「前沿防线 + 运行时限制」三层架构，但采用 Python 专属实现与规则。

1. **工具形态**：独立 `run_python_script` 工具（复用 Tool trait 框架，独立实现），沿用按 file_path 执行落盘脚本的模式，不做 agent 交互式 REPL。
2. **沙箱类型**：**不用 Docker / VM / 微内核**，使用 uv 创建并管理的**全局共享 venv**（可在跨机器部署时 `uv sync` 一键复现），Python 3.12。
3. **依赖白名单**：预装并锁定 `pandas numpy openpyxl python-docx pypdf requests`（初始集合）；2026-10-27 扩容为 `pandas numpy openpyxl python-docx pypdf requests jinja2 matplotlib pillow python-pptx lxml XlsxWriter pydantic`（`et-xmlfile` 为 openpyxl 传递依赖，随装不单独提示）；**不给脚本 `pip install` 权限**；venv 只装白名单库，未授权 `import` 因缺包而天然失败。白名单库版本经 uv 锁文件钉死，保证沙箱可复现。
4. **静态校验**：采用**正则快检**（与 `run_script_by_deno` 的 `ScriptValidator` 对称，零新依赖）作前沿防线，拦截 `subprocess / os.system / os.environ / pip / eval / exec / compile` 等进程、环境、动态执行能力，并对 `open()` 等路径字面量做 workspace 边界检查。import 策略用「禁止黑名单」（os/subprocess/socket/pty 等危险标准库），普通第三方库交由 venv 缺包天然拦截，避免维护两套名单脱节。
5. **运行时限制**：Rust 侧直接调 venv 的 `python` 二进制（进程内无 uv/pip 可调），CWD 锁死 workspace，叠加 `resource.setrlimit`（内存/CPU/文件数）与 `tokio::time::timeout` 超时杀进程。
6. **网络策略**：网络全开，不限制网络访问，**不禁官方内置网络库**（对齐 Deno 工具 `--allow-net` 现状，支持爬虫等联网场景）。

| 备选方案 | 优点 | 缺点 | 结论 |
|---------|------|------|------|
| Docker 容器沙箱 | 内核级隔离、防护彻底、依赖环境可控 | 需依赖 Docker daemon、冷启动开销大、对通用任务过度隔离（VM/容器级） | 放弃 |
| Python venv + 预装白名单（uv 管理） | 流程内、无额外运行时依赖、天然流式、uv 锁文件保证可复现 | 对抗性弱于 VM/容器级隔离 | 采纳 |
| RestrictedPython / PyPy sandbox | 进程内受限字节码、无额外运行时 | 防不住 C 扩展（numpy 等）、性能差、不支持数据处理场景 | 放弃 |
| 全局 pip + OS 级 set/环境变通方案 | 简单 | 无环境隔离、版本漂移不可控、未授权库可被引入 | 放弃 |

## 理由

1. **流程对齐**：沿用 `run_script_by_deno` 现有权限模型与按 file_path 执行模式，实现与维护成本低，语义与既有工具一致。
2. **轻量无外部依赖**：venv 不需要 Docker/VM 守护进程，启动即用，契合项目「轻量、开源、贴近既有工具链」的工程取向以及「统一状态管理、避免多套状态副本」的偏好。
3. **依赖可控且可复现**：uv 的锁文件 + 单一预装 venv 将白名单库版本与传递依赖钉死，脚本执行可复现；新增库须由开发者手动安装并同步白名单，杜绝脚本自行引入依赖。
4. **静态校验与现状一致**：正则快检与 `run_script_by_deno` 对称、零新依赖，实现与维护成本最低；venv 缺包 + 黑名单构成纵深防御，弥补正则的已知局限（注释/字符串内危险字符的误判与漏网）。
5. **沙箱语义自洽**：`sys.executable` 指向 venv 内 python，进程内不存在可调用的 uv/pip，天然满足「不给 pip install 权限」。
6. **网络全开对齐现状**：避免为 Python 单独引入与 Deno 不一致的网络策略，维护一致性。

## 正面后果

- agent 首次获得稳定的 Python 脚本执行能力，覆盖数据处理 / 文档 / 表格 / PDF 等结构化输出场景，与 Deno 工具互补。
- 通过与现有 run_script 对齐的权限模型，安全心智单一，运维与安全审计成本低。
- uv + 锁文件 + 单一预装 venv 使沙箱环境可复现、跨机器部署（本地 / Tencent / 4-Cards）一致。
- 序列化、静态校验、超时等均复用既有 Tool trait 与 runner 模式，代码结构高度对称，易于维护。

## 负面后果与缓解

- **对抗隔离弱于 VM/容器级**：通用任务不追求强对抗，静态校验 + 预装白名单 + rlimit 已足够；若未来需防御蓄意恶意代码，再评估引入强化沙箱（如语言层受限或 OS 级命名空间）——属后续决策，不在本决策范围。
- **venv 属全局共享**：多 conversation 共享同一白名单环境，不引入跨租户数据污染（脚本产物仍限各自 workspace，CWD 锁死）。
- **静态校验基于 ast 可能存在边缘漏网**：ast 校验优先真实 import 节点，叠加 venv 缺包天然拦截；对开放路径字面量（拼接的越权路径）存在局限，属与 Deno 现状同级的已知取舍，后续可引入 AST + 字符串常量分析增强。

---

## 修订记录

| 日期 | 变更摘要 |
|------|---------|
| 2026-09-09 | 初次建档：新增 run_python_script 工具，沙箱选型 uv 管理的 Python venv + 预装白名单库，权限模型对齐 run_script_by_deno |
| 2026-09-09 | 决策 4 修订：静态校验由 AST 改正则快检（与 run_script_by_deno 对称）；import 策略改「禁止黑名单」+ venv 缺包兜底，避免两套名单脱节；决策 5 确认补回 setrlimit 运行时限制 |
| 2026-10-27 | 决策 3 白名单扩容：新增 jinja2 / matplotlib / pillow / python-pptx / lxml / XlsxWriter / pydantic（et-xmlfile 为 openpyxl 传递依赖）；实测全部库在 512MB RLIMIT_AS + 256 NOFILE 下可导入并出图/生成 docx/pptx/xlsx，资源限制不误伤。同步 `deploy.sh::PY_WHITELIST_PKGS` 与 `py-preinstall-table` 提示词表 |