# 步骤 3：命令路由与结构化 argv 构造

> 文件：`src/agent/external/skill/skill_script.rs`（私有函数 `command_for`）
> 依赖：[步骤 1](./01-skill-tool-skeleton.md)（SkillScriptTool 调用本函数）；[步骤 2](./02-skill-path-whitelist.md) 产出路径

---

## 目标

实现 MUST1「结构化接口，绝不拼 shell 字符串」：按脚本扩展名路由到**命令白名单**中的解释器，并把全部参数以 `argv` 数组原样传给 `Command`，任何情况都不拼接 shell 字符串。命令本身也白名单限死。

---

## 模块结构

```
src/agent/external/skill/skill_script.rs
└── fn command_for(path, script, args, with) -> Result<RoutedCommand, String>   ← 本步骤（文件内私有函数 + 私有类型）
```

---

## 核心定义

```rust
/// 可执行的解释器命令白名单（命令名，不含路径；TODO 若需固定二进制路径可在此扩展）。
const ALLOWED_COMMANDS: &[&str] = &["uv", "python3", "bash", "swift"];

/// 单条已路由命令：命令名 + 结构化 argv（含脚本路径与透传参数）
pub struct RoutedCommand {
    pub program: String,
    pub argv: Vec<String>,
}

/// 按扩展名路由脚本到白名单解释器，并构造结构化 argv（MUST1）。
///
/// - .py   → `uv run --with <with?> <script> <args...>`
/// - .sh   → `bash <script> <args...>`
/// - .swift→ `swift <script> <args...>`
/// - 其它  → Err（脚本类型白名单外）
pub fn command_for(
    script_path: &std::path::Path,
    script: &str,
    args: &[String],
    with: Option<&str>,
) -> Result<RoutedCommand, String> {
    let ext = script_path.extension().map(|s| s.to_str().unwrap_or("")).unwrap_or_default();
    let mut argv = Vec::new();
    match ext {
        "py" => {
            argv.push("run".to_string());      // uv run
            if let Some(w) = with {
                if w.split_whitespace().any(|t| !t.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_' || c == '.')) {
                    return Err("with 参数含非法字符".to_string());  // with 仅接受包名形态
                }
                argv.push("--with".to_string());
                argv.push(w.to_string());
            }
            argv.push(script_path.to_string_lossy().into_owned());
            (String::from("uv"), argv)
        }
        "sh" => (String::from("bash"), { argv.push(script_path.to_string_lossy().into_owned()); argv }),
        "swift" => (String::from("swift"), { argv.push(script_path.to_string_lossy().into_owned()); argv }),
        _ => return Err(format!("不支持的脚本类型：.{ext}（允许 py/sh/swift）")),
    }
    // 注入透传参数（全部作为位置参数，从不出现在命令字符串拼接中）
    for a in args {
        argv.push(a.clone());
    }
    let program = /* argv 首元素对应的命令名，见上 match —— 用单独的 program 字段 */;
    Ok(RoutedCommand { program, argv })
}
```

> 说明：`match` 各分支同时产出 `program` 与 `argv`；伪代码中 `program` 单独赋值，避免歧义。

执行端（步骤 4）统一用：
```rust
let mut cmd = tokio::process::Command::new(&routed.program);
cmd.args(&routed.argv);   // ← 关键：argv 数组，绝不 .shell()
    .current_dir(workspace)
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
```

---

## 调用关系

```
SkillScriptTool::call
  ├→ resolve_script(base_dir, script) → PathBuf
  └→ command_for(path, script, args, with) → RoutedCommand
        └→ step4 以 cmd.args(&routed.argv) 执行（无字符串拼接）
```

---

## 设计要点

1. **`argv` 数组 + `.args()`，绝无 `shell`**：命令、脚本路径、`--with`、透传参数全部作为独立的 `argv` 元素，交给 `Command::args()`。`tokio::process::Command` 默认不经过 `/bin/sh`，故 LLM 传 `"; rm -rf"` 也只是一条普通位置参数，不可能成为 shell 元字符——这是 MUST1 的技术基座。
2. **命令名白名单 `ALLOWED_COMMANDS`**：只在 `uv / python3 / bash / swift` 之间路由，不给 LLM 任意命令名；`program` 由内部 match 决定，不取用户输入。
3. **`with` 参数形态白名单**：仅接受字母/数字/`-`/`_`/`.`（包名形态），拒绝空格/引号，防 `uv` 的 `--with` 注入。
4. **按扩展名路由即「脚本白名单」的补充**：`.py/.sh/.swift` 之外拒绝，与步骤 2 的文件白名单共同构成"只能跑 skill 脚本"的闭环。
5. **复用优先级**：`uv` 即用户既有工具链（trae-pptx SKILL.md 已用 `uv run --with python-pptx`），不引入新运行时；命令路由逻辑简单，不抽公共 trait，直接函数化。
6. **why not `python3` 直接跑 `.py`**：uv 提供依赖隔离（`--with` 装 python-pptx 等不进全局环境），与既有 skill 约定一致；`.py` 无 `with` 时仍走 uv 作为统一入口（uv 本身可在无依赖时等同直接运行）。