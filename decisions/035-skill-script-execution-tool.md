# ADR-035：Skill 捆绑脚本可信执行工具 run_skill_script

> **状态**：Accepted
> **日期**：2026-09-02
> **关联决策**：ADR-019（Web Structure 工具）、ADR-022（工具职责与白名单）、ADR-008/031（Skill 供给与所有权）、ADR-003（行为契约治理）

---

## 背景与问题

- 既有 `run_script` 是 **Deno 沙箱**，只执行 LLM 生成的 TS/JS，权限仅为 workspace 读写 + 网络（[runner.rs](../src/agent/tool/builtin/script/runner.rs) 的 `exec_deno` 无 `--allow-run`）。
- Skill 捆绑脚本（如 `skills/trae-pptx/scripts/`）是 **Python / Bash / Swift**，SKILL.md 指引用本机 `uv` / `python3` / `bash` / `soffice` 执行。它们既不能被 Deno 解释，`run_script` 也无 `--allow-run` 无法 spawn——**skill 脚本当前无执行通道，skill 无法投入生产使用**。
- 用户明确不需要给 LLM"任意代码执行 / 任意 Python"能力，只要求 skill **自带的、可信的**脚本能无阻塞运行。

## 决策

新增内置工具 `run_skill_script`，采用「**文件限制更窄、权限给得更宽**」的可信脚本执行模型：本机直跑（复用 `uv` / `python3` / `bash` / `soffice` 等原生命令），安全重心从「脚本能做什么」转移到「脚本是谁」。以下三条为 MUST 约束，缺一不可：

1. **结构化接口，绝不拼 shell 字符串（MUST）**：工具只接受结构化参数 `{ skill, script, args[], with? }`，内部用 `Command` 的 **argv 数组**逐个传入，禁止任何把参数字符串拼接进 shell 的行为。LLM 传入 `"; rm -rf"` 只是普通参数，不构成注入面。
2. **文件白名单（MUST）**：`script` 字段只接受 `skills/<skill>/scripts/` 目录下**已存在**的文件名，且仅当该文件位于 `scripts/` 一层深内。杜绝执行任意路径 / 任意代码。
3. **`skills/` 目录只读铁律（MUST）**：workspace 与 `skills/` 根物理隔离，LLM 可写范围（workspace / `write_file` 目标）不得覆盖 `skills/`。一旦 AI 能改写 `scripts/` 下的脚本，白名单即失效 → 退化为任意代码执行。

**运行时环境（2026-10-27 补充）**：`.py` 脚本经 `uv run` 执行时，**与 `run_python_script` 共用同一个预装 venv**（ADR-041 白名单同源），不再默认落到裸系统 Python、也无须逐次 `--with` 联网装包。环境选择靠 `deploy.sh` 启动 gateway / worker 时注入 `VIRTUAL_ENV`（uv 据此选中该 venv）；未注入时 uv 仍按既有规则向父目录探测 `.venv`。`with` 参数语义不变：在其上叠加**临时**环境，不回写共享 venv。

备选方案对比表：

| 备选方案 | 优点 | 缺点 | 结论 |
|---------|------|------|------|
| run_skill_script（文件白名单 + 结构化接口 + 目录只读） | 本机直跑最贴合 skill；安全靠「调用边界 + 脚本可信」；无 Docker 依赖；拆三条 MUST 可单点验证 | 逻辑防线依赖两条硬约束落实 | **采纳** |
| 扩展现有 run_script 加 `--allow-run` 白名单 | 实现最轻 | LLM 可变相通过 Deno 脚本 spawn 任意 bash/python，安全面失控；违背"不给 AI 任意代码"诉求 | 放弃 |
| Docker / 较重容器沙箱 | 多一道物理隔离 | 重、依赖 Docker；skill 需本机 soffice/swiftc，容器反而更麻烦；与"轻"诉求相悖 | 放弃 |
| 本机直跑 + 纯人工审批 | 有兜底 | 无法做到"无阻塞"自动运行；仅作可选强化 | 部分采纳（作为可选增强，非主机制） |

## 理由

1. **安全模型本质不同**：`run_script` 防「不信任代码」（LLM 任意生成）→ 必须压缩能力；`run_skill_script` 防「不能乱执行」→ 只跑可信的 skill 脚本，放开能力也安全。安全重点从「脚本能做什么」转为「脚本是谁」。
2. **贴合 skill 现状**：trae-pptx 等 skill 依赖本机 `uv`/`soffice`/`swiftc`，本机直跑而非容器，天然匹配。
3. **轻量即为最佳**：与 Cursor / Trae agent 等主流智能体一致——默认不做 OS 级沙箱，靠「结构化收窄接口 + 本机执行 + 白名单」构成轻沙箱，避免每次执行拉起容器。
4. **三条 MUST 可独立验证**：结构化接口挡住了注入、文件白名单挡住任意执行、目录只读挡住脚本篡改，每一环都能落到审计 / 测试断言。

## 正面后果

- Skill 捆绑脚本获得无阻塞执行通道，skill 可投入生产。
- 不给 LLM 任意代码执行/任意 Python 能力，安全诉求得到满足。
- 边界清晰的三条 MUST 约束可单点审计与测试。
- 复用 `audit.rs` 既有 `ScriptValidator` 静态校验作为脚本准入，标准统一。

## 负面后果与缓解

- 「宽权限」意味着可信脚本以当前用户身份直跑、可读写更广范围。缓解：仅凭校验过的脚本内容执行；`skills/` 只读铁律作为底线；脚本准入复用 `ScriptValidator`。
- 参数透传若脚本内部将参数拼进命令，仍有注入风险。缓解：参数仅作位置参数数组传递；脚本本身在 `scripts/` 白名单内且经受静态校验。
- 需同步契约（`spec/`）、工具注册、文档、测试。缓解：走 `facai-plan` 出实现计划、`facai-coding` 实现、`facai-contract` 同步契约、`facai-selfcheck` 自检闭环。

---

## 修订记录

| 日期 | 变更摘要 |
|------|---------|
| 2026-09-02 | 初次建档 |
| 2026-10-27 | 补「运行时环境」：`.py` 与 `run_python_script` 共用 ADR-041 预装 venv（deploy.sh 注入 `VIRTUAL_ENV`），`--with` 仍为叠加临时环境 |