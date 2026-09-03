# 步骤 4：执行器与输出回填

> 文件：`src/agent/external/skill/skill_script.rs`（私有函数 `run_command` + `SkillScriptTool::call` 补全）
> 依赖：[步骤 2](./02-skill-path-whitelist.md)、[步骤 3](./03-skill-command-argv.md)（路径 + 命令）

---

## 目标

把步骤 3 的 `RoutedCommand` 真正执行：CWD 设为 workspace、带超时、合并 stdout/stderr、截断输出，统一回填 `ToolResult`。同时落实 MUST3「`skills/` 目录只读」——执行环境不写 skill 目录。

---

## 模块结构

```
src/agent/external/skill/skill_script.rs
└── fn run_command(routed, workspace) + SkillScriptTool::call  ← 本步骤（文件内私有函数）
```

---

## 核心定义

```rust
pub const SKILL_TIMEOUT_SECS: u64 = 120; // 与 run_script 超时对齐

/// 执行路由好的命令，返回截断后的合并输出文本（失败含 stderr）。
///
/// - CWD = workspace（脚本读相对路径/写产物都落在 workspace，符合 MUST3）
/// - CWD 不设在 skill 目录 → 工具自身不写 skill 目录
/// - 超时 SKILL_TIMEOUT_SECS
pub async fn run_command(
    routed: &RoutedCommand,
    workspace: &Path,
) -> anyhow::Result<String> {
    let mut cmd = tokio::process::Command::new(&routed.program);
    cmd.args(&routed.argv)
        .current_dir(workspace)
        .env("SKILL_DIR", /* 技能 base_dir，注入给脚本便于访问 reference 资源 */)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let child = cmd.spawn()?;
    let output = tokio::time::timeout(Duration::from_secs(SKILL_TIMEOUT_SECS), child.wait_with_output())
        .await
        .map_err(|_| anyhow::anyhow!("脚本执行超时（{SKILL_TIMEOUT_SECS} 秒）"))??;

    let out = String::from_utf8_lossy(&output.stdout);
    let err = String::from_utf8_lossy(&output.stderr);
    if output.status.success() {
        Ok(truncate(out))
    } else {
        anyhow::bail!("{}", truncate(&format!("{}\n--- stderr ---\n{}", out, err)))
    }
}

/// 截断：复用 tool/builtin 的公共截断函数（单向依赖 external/skill → tool，不新造）
fn truncate(s: &str) -> String {
    crate::agent::tool::builtin::truncate_text(s, 10 * 1024)
}
```

### `SkillScriptTool::call` 全流程（本步骤补全）

```rust
async fn call(&self, args: serde_json::Value, ctx: &ToolContext) -> ToolResult {
    let skill = match args.get("skill").and_then(|v| v.as_str()) { Some(s) => s, None => return ToolResult::error(&ctx.session_id, "缺少 skill 参数") };
    let script = match args.get("script").and_then(|v| v.as_str()) { Some(s) => s, None => return ToolResult::error(&ctx.session_id, "缺少 script 参数") };
    let aargs: Vec<String> = args.get("args").and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
    let with = args.get("with").and_then(|v| v.as_str());

    // 白名单1：catalog 内技能 → base_dir
    let manager = match &ctx.skills { Some(m) => m, None => return ToolResult::error(&ctx.session_id, "run_skill_script 未接线（缺少技能管理器）") };
    let meta = match manager.get_meta(skill) {
        Some(m) => m,
        None => return ToolResult::error(&ctx.session_id, format!("未知技能：{skill}")),
    };
    let base_dir = std::path::Path::new(&meta.base_dir);

    // 白名单2：scripts/ 一层深文件
    let script_path = match resolve_script(base_dir, script) { Ok(p) => p, Err(e) => return ToolResult::error(&ctx.session_id, e) };

    // MUST1：命令路由 + argv 数组
    let routed = match command_for(&script_path, script, &aargs, with) { Ok(c) => c, Err(e) => return ToolResult::error(&ctx.session_id, e) };

    match run_command(&routed, &ctx.workspace).await {
        Ok(text) => ToolResult::ok(&ctx.session_id, text),
        Err(e) => ToolResult::error(&ctx.session_id, format!("脚本执行失败：{e}")),
    }
}
```

---

## 调用关系

```
SkillScriptTool::call
  ├→ SkillManager.get_meta(skill)        → base_dir（MUST：白名单1）
  ├→ resolve_script                      → PathBuf（MUST：白名单2）
  ├→ command_for                         → RoutedCommand（MUST1）
  └→ run_command(routed, ctx.workspace)
        → Command{program, argv}.current_dir(workspace) → Output → 截断文本
```

---

## 设计要点

1. **CWD = workspace，非 skill 目录（MUST3 落地）**：执行环境不落在 skill 目录，工具自身不产生写 skill 目录的路径；脚本如需写文件，使用相对路径将落在 workspace，符合 Isolated workspace 语义。
2. **信任边界（MUST3 的澄清——本机直跑下为约定性而非系统隔离）**：ADR-035 已选本机原生命令直跑（非容器），脚本以当前用户权限运行，**若写绝对路径可写任意处（含 skills/）**。`skills/` 只读依赖「脚本可信（skill 作者预置且经受 audit 静态校验）+ 工具自身 CWD=workspace、不写 skill 目录」这一约定保证，**非进程/文件系统级强隔离**。这是本机直跑方案的固有取舍，计划内明示，避免误以为有硬隔离。
3. **注入 `SKILL_DIR` 环境变量**：脚本可通过它定位 skill 目录内 `<skill_dir>/scripts`、`references/` 等只读资源，无需拼接绝对路径；这是"允许脚本读 skill 资源、但不写"的折中，与 MUST3 不矛盾（只读）。
4. **超时复用 `run_script` 的 120s 上限**：爬虫/渲染类 skill 脚本可能耗时，给足宽裕；超时错误可读回给 LLM。
5. **输出截断复用 `builtin::truncate_text`**：该公共函数已存在（data/http/search 共用），直接复用，不新造截断逻辑（复用优先）。
6. **错误语义区分**：白名单/路由错误（步骤2/3 返回的 `String`）属"参数不合法"，原文透传；执行失败才包 `脚本执行失败：` 前缀，便于 LLM 区分参数问题与运行失败。