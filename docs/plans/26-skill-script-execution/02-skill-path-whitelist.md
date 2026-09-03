# 步骤 2：脚本路径白名单解析

> 文件：`src/agent/external/skill/skill_script.rs`（私密函数 `resolve_script`）
> 依赖：[步骤 1](./01-skill-tool-skeleton.md)（SkillScriptTool::call 调用本函数）

---

## 目标

实现 MUST2「文件白名单」：给定技能 `base_dir` 与 LLM 传入的 `script` 名，解析并校验其**必须**落在 `base_dir/scripts/` 一层深内、且为已存在文件；任何越界/不存在/目录路径一律拒绝。

---

## 模块结构

```
src/agent/external/skill/skill_script.rs
└── fn resolve_script(base_dir, script) -> Result<PathBuf, String>   ← 本步骤（文件内私有函数）
```

---

## 核心定义

```rust
/// 解析并校验 skill 脚本路径（MUST2 文件白名单）。
///
/// 规则：
/// - `script` 必须是简单文件名：不含 `/`、不含 `..`、可含扩展名
/// - 目标 = base_dir/scripts/<script>，必须真实存在此文件
/// - 用 canonicalize + strip_prefix(base_dir/scripts) 双保险，拒绝符号链接/.. 越界
/// - 仅授权 `scripts/` 一层深，不接受子目录
pub fn resolve_script(base_dir: &Path, script: &str) -> Result<PathBuf, String> {
    // 1) 文件名形态校验：顶层 component 数量必须为 1（无 `/`）
    //    且 filename 不得是 "." ".."
    let file_name = validate_single_component(script)?;

    // 2) 拼接 scripts 目录
    let scripts_dir = base_dir.join("scripts");

    // 3) 真实路径校验：canonicalize 后必须仍位于 scripts_dir 之内
    let candidate = scripts_dir.join(file_name);
    if !candidate.is_file() {
        return Err(format!("脚本不存在：{file_name}（须位于 {}/scripts/）", base_dir.display()));
    }
    let real = candidate.canonicalize().map_err(|e| format!("脚本解析失败：{e}"))?;
    let scripts_real = scripts_dir.canonicalize().map_err(|e| format!("scripts 目录解析失败：{e}"))?;
    if real.starts_with(&scripts_real)
        && real.parent() == Some(&scripts_real)   // 一层深，拒绝子目录
    {
        Ok(real)
    } else {
        Err("脚本路径越界：仅允许 skill/scripts/ 一层深内文件".to_string())
    }
}

/// 校验简单文件名：仅一个顶层组件，非 "." / ".."
fn validate_single_component(name: &str) -> Result<&str, String> {
    let c = Path::new(name);
    let mut it = c.components();
    if it.next().is_none() {
        return Err("脚本名为空".to_string());
    }
    if it.next().is_some() {
        return Err(format!("脚本名含路径分隔，仅允许文件名：{name}"));
    }
    let f = c.file_name().and_then(|s| s.to_str()).unwrap_or("");
    if f.is_empty() || f == "." || f == ".." {
        return Err(format!("非法脚本名：{name}"));
    }
    Ok(f)
}
```

---

## 调用关系

```
SkillScriptTool::call
  └→ (从 ctx.skills.get_meta(skill) 拿 base_dir)
      └→ resolve_script(base_dir, script) → Result<PathBuf, String>
            └→ Ok(real_path) 交给步骤 3 命令构造
```

---

## 设计要点

1. **`components()` 单组件校验拒绝所有分隔符**：LLM 传 `../evil.sh`、`scripts/x.sh`、`a/b.sh` 都会被 `components()` 计数 >1 拦截；`validate_single_component` 再把 `.` / `..` 挡掉，从源头杜绝路径穿越。
2. **`canonicalize` 双保险**：即便文件系统里有符号链接把 `scripts/foo.py` 指向外部，`canonicalize` 解析到真实路径后再做 `starts_with(scripts_real)` 校验也会拦截——防止软链逃逸（MUST2 的硬保证）。
3. **`parent() == scripts_real` 一层深**：白名单明确限定 `scripts/` 直接子文件，不接受 `scripts/sub/x.sh`，与 `audit.rs` 现有"scripts/ 一层深"扫描口径完全一致，复用既有语义。
4. **失败用 `String` / 工具层转 `ToolResult::error`**：路径校验错误属于"参数不合法"，以可读文本回给 LLM 修正，而非 panic。
5. **复用优先级**：不新建"目录白名单枚举"——白名单即「catalog 技能 → `base_dir` → `scripts/` 子目录」这条由 SkillManager / audit 已有结构确定的权威路径，本模块只做校验，不复制目录元数据。