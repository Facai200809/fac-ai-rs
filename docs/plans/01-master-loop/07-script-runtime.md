# 步骤 7：脚本运行时工具（run_script + Deno 沙箱 + 安全校验）

> 文件：`src/agent/tool/builtin/script/`（多文件模块）
> 依赖：[步骤 1](./01-core-types.md)（Tool trait）、[步骤 2](./02-tool-registry.md)（注册）

---

## 目标

实现方案决策中最核心的差异化能力：一个**可用但可控**的 Deno 脚本运行时。agent 可以生成 TS/JS 脚本处理大数据（如 500M CSV 聚合），但脚本受两道安全防线约束：依赖白名单 + 静态校验。

---

## 模块结构

```
src/agent/tool/builtin/script/
├── mod.rs              ← ScriptTool：Tool trait 实现 + 模块出口
├── runner.rs           ← DenoRunner：实际执行 Deno 进程
├── validator.rs        ← ScriptValidator：静态安全校验
└── allowlist.rs        ← 依赖白名单配置
```

> 沙箱组件是 `run_script` 的内部实现，不再独立为 `sandbox/` 顶层目录，
> 而是作为 `script/` 模块内的同级文件，内聚更紧。

---

## 7.1 ScriptTool（Tool trait 实现）

> **设计约束：沙箱是 `run_script` 的固有属性，不可选、不可绕过。**
>
> LLM 调用 `run_script` 时只提供 `code` 参数，脚本执行必然走 Deno 沙箱。
> 不存在“不开沙箱直接跑”的选项——这是工具内部硬编码行为，
> 不是 LLM 可以配置的参数。

```rust
use crate::agent::tool::{Tool, ToolContext};
use crate::shared::schema::chat::ToolResult;
use super::{DenoRunner, ScriptValidator};  // 同模块内 runner / validator

/// 脚本执行工具——agent 的核心通用能力
///
/// workspace 从 ToolContext 动态获取（per-conversation 隔离），不在构造时固定。
pub struct ScriptTool {
    runner: DenoRunner,
    validator: ScriptValidator,
}

impl ScriptTool {
    pub fn new(deno_path: PathBuf) -> Self {
        Self {
            runner: DenoRunner::new(deno_path),
            validator: ScriptValidator::new(),
        }
    }
}

#[async_trait]
impl Tool for ScriptTool {
    fn name(&self) -> &str { "run_script" }

    fn description(&self) -> &str {
        "执行 TypeScript/JavaScript 脚本处理数据。\
         适用于大数据聚合、格式转换、精确计算等 LLM 不适合的重活。\
         脚本只能使用预置的标准库和白名单三方库，\
         文件读写限 workspace 目录。"
    }

    fn schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "code": {
                    "type": "string",
                    "description": "TypeScript 脚本源码"
                }
            },
            "required": ["code"]
        })
    }

    fn read_only(&self) -> bool { false }  // 有状态，串行调度

    async fn call(&self, args: serde_json::Value, ctx: &ToolContext) -> ToolResult {
        let code = args["code"].as_str().unwrap_or("");

        // 防线 2：静态校验（workspace 从 ctx 动态获取）
        if let Err(violations) = self.validator.validate(code, &ctx.workspace) {
            return ToolResult::error(
                &ctx.session_id,  // 注：实际应用 tool_use_id
                format!("脚本安全校验未通过：\n{}", violations.join("\n"))
            );
        }

        // 执行脚本（workspace 从 ctx 动态获取）
        match self.runner.run(code, ctx).await {
            Ok(output) => ToolResult::ok("", output),
            Err(e) => ToolResult::error("", format!("脚本执行失败：{e}")),
        }
    }
}
```

---

## 7.2 防线 1：依赖白名单（allowlist.rs）

```rust
use std::collections::HashSet;

/// 依赖白名单——允许 import 的模块
pub struct DependencyAllowlist {
    /// 允许的 import 前缀/精确名
    allowed: HashSet<String>,
}

impl DependencyAllowlist {
    pub fn new() -> Self {
        let allowed = HashSet::from([
            // Deno 官方标准库
            "jsr:@std/".to_string(),
            // 白名单三方库
            "npm:csv-parse".to_string(),
            "npm:date-fns".to_string(),
            "npm:node-forge".to_string(),
            // 可配置扩展...
        ]);
        Self { allowed }
    }

    /// 检查 import 路径是否允许
    pub fn is_allowed(&self, import_path: &str) -> bool {
        self.allowed.iter().any(|prefix| import_path.starts_with(prefix))
    }
}
```

### 运行时约束

依赖白名单有两层保障：

```
层 1：静态校验（validator.rs）
  → 扫描代码中的 import 语句，检查是否在白名单内
  → 未授权的 import 直接拒绝执行

层 2：Deno 运行时权限（runner.rs）
  → 启动 Deno 时传 --no-npm --no-prompt --cached-only
  → 禁止运行时动态下载包
```

---

## 7.3 防线 2：脚本静态校验（validator.rs）

```rust
use regex::Regex;

/// 脚本静态校验器
pub struct ScriptValidator {
    /// 禁止的 API 调用模式
    forbidden_patterns: Vec<(Regex, String)>,
    /// 依赖白名单
    allowlist: DependencyAllowlist,
}

impl ScriptValidator {
    pub fn new() -> Self {
        let forbidden = vec![
            // 进程创建
            (Regex::new(r"Deno\.(run|Command)").unwrap(), "禁止进程创建".into()),
            // 网络监听
            (Regex::new(r"Deno\.(listen|serve)").unwrap(), "禁止端口监听".into()),
            // 动态导入
            (Regex::new(r"import\s*\(").unwrap(), "禁止动态 import".into()),
            // eval
            (Regex::new(r"\beval\s*\(").unwrap(), "禁止 eval".into()),
            // 环境变量读取
            (Regex::new(r"Deno\.env").unwrap(), "禁止读取环境变量".into()),
        ];

        Self {
            forbidden_patterns: forbidden,
            allowlist: DependencyAllowlist::new(),
        }
    }

    /// 校验脚本——返回 Err(violations) 或 Ok(())
    pub fn validate(&self, code: &str, workspace: &Path) -> Result<(), Vec<String>> {
        let mut violations = Vec::new();

        // 1. 检查禁止的 API 模式
        for (pattern, reason) in &self.forbidden_patterns {
            if pattern.is_match(code) {
                violations.push(format!("检测到违规：{reason}"));
            }
        }

        // 2. 检查 import 是否在白名单
        for import in self.extract_imports(code) {
            if !self.allowlist.is_allowed(&import) {
                violations.push(format!("未授权的依赖：{import}"));
            }
        }

        // 3. 检查路径引用是否在 workspace 内
        for path_literal in self.extract_path_literals(code) {
            if !self.is_within_workspace(&path_literal, workspace) {
                violations.push(format!("越权路径访问：{path_literal}"));
            }
        }

        if violations.is_empty() {
            Ok(())
        } else {
            Err(violations)
        }
    }

    /// 提取所有 import 路径
    fn extract_imports(&self, code: &str) -> Vec<String> { ... }

    /// 提取代码中的路径字面量
    fn extract_path_literals(&self, code: &str) -> Vec<String> { ... }

    /// 判断路径是否在 workspace 内（规范化后做前缀比较）
    fn is_within_workspace(&self, path: &str, workspace: &Path) -> bool { ... }
}
```

---

## 7.4 DenoRunner（runner.rs）

```rust
use std::process::Stdio;
use tokio::process::Command;

/// Deno 脚本执行器
///
/// workspace 不再在构造时固定，而是从 ToolContext 动态获取
/// （每个 conversation 独立隔离）。
pub struct DenoRunner {
    /// Deno 二进制路径
    deno_path: PathBuf,
}

impl DenoRunner {
    pub fn new(deno_path: PathBuf) -> Self { ... }

    /// 执行脚本
    ///
    /// workspace 从 ctx 动态获取，确保脚本执行在正确的 conversation 隔离目录内。
    ///
    /// 安全约束通过 Deno CLI flags 实现：
    /// --allow-read=<workspace>   文件读仅限 workspace
    /// --allow-write=<workspace>  文件写仅限 workspace
    /// --allow-net=<allowlist>    网络仅限白名单域名
    /// --no-prompt                禁止交互式权限请求
    /// --cached-only              禁止运行时下载依赖
    pub async fn run(&self, code: &str, ctx: &ToolContext) -> anyhow::Result<String> {
        let workspace = &ctx.workspace;
        // 1. 写脚本到 workspace 内的临时文件
        let script_path = workspace.join(format!(".script_{}.ts", ctx.turn));
        tokio::fs::write(&script_path, code).await?;

        // 2. 构造 Deno 命令
        let output = Command::new(&self.deno_path)
            .args([
                "run",
                // ── 权限裁剪（workspace 从 ctx 动态获取）──
                &format!("--allow-read={}", workspace.display()),
                &format!("--allow-write={}", workspace.display()),
                "--allow-net=api.example.com,registry.npmjs.org",  // 网络白名单
                "--no-prompt",
                "--cached-only",
                // ── 资源限制 ──
                "--v8-flags=--max-old-space-size=512",  // 内存上限 512MB
                script_path.to_str().unwrap(),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()  // （实际用 tokio::time::timeout 包裹）
            .await?;

        // 3. 清理临时文件
        let _ = tokio::fs::remove_file(&script_path).await;

        // 4. 返回结果
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).to_string())
        } else {
            anyhow::bail!("{}", String::from_utf8_lossy(&output.stderr))
        }
    }
}
```

---

## 7.5 两道防线协同

```
agent 生成脚本代码
       │
       ▼
┌──────────────────────────────────────┐
│  防线 1：依赖白名单（静态校验阶段）      │
│  · 扫描 import 语句                    │
│  · 未在白名单 → 拒绝                   │
└──────────────────────────────────────┘
       │ 通过
       ▼
┌──────────────────────────────────────┐
│  防线 2：静态安全校验（validator.rs）   │
│  · 禁止 API 模式扫描                  │
│  · 路径边界检查                        │
│  · 可疑模式扫描                        │
└──────────────────────────────────────┘
       │ 通过
       ▼
┌──────────────────────────────────────┐
│  Deno 运行时（CLI flags 层）            │
│  · --allow-read=<workspace>            │
│  · --allow-write=<workspace>           │
│  · --allow-net=<allowlist>             │
│  · --no-prompt --cached-only           │
│  · 内存上限 + 超时                      │
└──────────────────────────────────────┘
       │
       ▼
  stdout → ToolResult::ok()
  stderr → ToolResult::error()
```

三层防护，纵深防御：
- **静态校验**拦截已知恶意模式（快、准，但可被绕过）
- **Deno CLI flags** 是运行时硬限制（不可绕过）
- 两层叠加，静态校验做到的 Deno flags 不需要触发，提升用户体验

---

## 7.6 调用关系

```
ScriptTool (Tool trait 实现)
  │
  ├── ScriptValidator::validate(code, workspace)
  │     ├── DependencyAllowlist::is_allowed(import)
  │     ├── 禁止模式正则扫描
  │     └── 路径边界检查
  │
  └── DenoRunner::run(code, ctx)
        ├── 写临时文件到 workspace
        ├── tokio::process::Command 启动 Deno
        │   带权限 flags + 资源限制 + 超时
        ├── 收集 stdout / stderr
        └── 清理临时文件 → 返回结果
```

---

## 7.7 设计要点

1. **ScriptTool 是 stateful tool（`read_only = false`）**：脚本可能写文件、修改状态，走串行调度。

2. **超时必须有**：DenoRunner 用 `tokio::time::timeout` 包裹 `Command::output()`，超时杀进程。超时时间从 `SessionConfig::tool_timeout_secs` 取。

3. **静态校验是正则而非 AST**：正则简单但可能误判（如注释中的 `eval(`）。初版用正则，未来可引入 swc（Deno 的 TS 解析器）做 AST 级分析。编码时需在注释中标注此局限。

4. **网络白名单可配置**：允许的域名列表从 AppConfig 读取（后续步骤），初版可硬编码常用域名。

5. **临时文件清理**：无论脚本成功失败，都要清理 workspace 内的临时脚本文件，避免泄露。

6. **输出截断**：脚本 stdout 可能很大（如打印整个 CSV）。ToolResult 的 content 在回传前需截断（如限制 10KB），超长则截断并附加 `...（输出已截断，共 N 字节）`。

---

## 7.8 典型场景示例（500M CSV 分析）

```
用户："分析这份 500M 的销售 CSV"

LLM reason:
  "数据太大无法直接读，我写个脚本做聚合统计"

LLM tool_use: run_script({
  code: `
    import { parse } from "npm:csv-parse";
    import { createReadStream } from "node:fs";

    // 流式读取，按地区聚合销售额
    const totals = {};
    const parser = parse({ columns: true });
    const stream = createReadStream("sales.csv").pipe(parser);

    for await (const row of stream) {
      const region = row.region;
      totals[region] = (totals[region] || 0) + Number(row.amount);
    }
    console.log(JSON.stringify(totals, null, 2));
  `
})

  → 防线 1：csv-parse 在白名单 ✓
  → 防线 2：无禁止 API，路径在 workspace 内 ✓
  → Deno 执行：流式聚合 500M，输出几 KB 的 JSON 摘要

LLM feedback: 拿到 {"华东": 1200000, "华北": 800000, ...}
LLM reason: "华东地区销售额最高，建议..."
```
