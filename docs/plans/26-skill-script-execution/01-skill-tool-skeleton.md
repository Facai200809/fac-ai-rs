# 步骤 1：SkillScriptTool 骨架与参数 schema

> 文件：`src/agent/external/skill/skill_script.rs`（新增）+ `external/skill/mod.rs`（登记）
> 依赖：无（基础类型先行）

---

## 目标

定义 `run_skill_script` 工具的骨架：名称、描述、参数 JSON Schema（`skill` 用 catalog 枚举）、`Tool` trait 实现壳，为后续步骤铺垫接口。

---

## 模块结构

```
src/agent/external/skill/
├── mod.rs               ← pub mod skill_script; + re-export SkillScriptTool
└── skill_script.rs      ← SkillScriptTool（本步骤）+ 解析/命令/执行私有函数（步骤2-4）
```

`mod.rs` 变更：
```rust
mod skill_script;
pub use skill_script::SkillScriptTool;
```

---

## 核心定义

```rust
/// Skill 捆绑脚本执行工具——run_skill_script。
///
/// 安全模型（ADR-035，三 MUST）：
/// 1. 结构化接口：只收 `{skill, script, args[], with?}`，执行走 argv 数组，绝不拼 shell。
/// 2. 文件白名单：`script` 只接受 `skills/<skill>/scripts/` 一层深内已存在文件。
/// 3. skills/ 目录只读：工具自身不写 skill 目录，CWD 与产物落在 workspace。
pub struct SkillScriptTool {
    /// catalog 技能名快照（构造时取自 SkillManager，用于 schema enum，防幻觉）
    names: Vec<String>,
}

impl SkillScriptTool {
    /// 构造工具；由 SkillManager 在注册时调用（catalog 空时不注册，复用 activate_skill 的 D7 约定）
    pub fn new(manager: &std::sync::Arc<crate::agent::external::skill::SkillManager>) -> Self {
        Self { names: manager.names() }
    }

    /// 直接以技能名清单构造（单元测试用，规避跨模块私有字段访问）
    #[cfg(test)]
    pub fn from_names(names: Vec<String>) -> Self {
        Self { names }
    }
}

#[async_trait::async_trait]
impl crate::agent::tool::Tool for SkillScriptTool {
    fn name(&self) -> &str { "run_skill_script" }

    fn description(&self) -> &str {
        "执行已激活技能 scripts/ 目录下的捆绑脚本（Python/Bash/Swift）。\
         用于 skill 定义的数据提取、格式转换、渲染等本机命令。\
         script 参数必须是该技能 scripts/ 下已存在的文件名；args 为透传的字符串位置参数；with 为 .py 脚本经 uv 附加的依赖包。\
         执行 CWD 为 workspace，产物请写到 workspace 内路径。"
    }

    fn schema(&self) -> serde_json::Value { { ... } }  // 见下

    fn read_only(&self) -> bool { false }  // 可能写产物，串行调度

    async fn call(&self, args: serde_json::Value, ctx: &ToolContext) -> ToolResult { { ... } }  // 后续步骤填充
}
```

### 参数 schema（`schema()` 返回值）

```rust
serde_json::json!({
  "type": "object",
  "properties": {
    "skill": { "type": "string", "enum": self.names,
               "description": "catalog 内技能名（enum 限定，防幻觉）" },
    "script": { "type": "string",
               "description": "skill/scripts/ 下已存在的脚本文件名，不含路径分隔" },
    "args": { "type": "array", "items": { "type": "string" },
              "description": "透传给脚本的字符串位置参数，按序追加" },
    "with": { "type": "string",
              "description": "（仅 .py）uv 附加依赖，如 \"python-pptx\"" }
  },
  "required": ["skill", "script"]
})
```

---

## 调用关系

```
LLM --tool_use(run_skill_script, {skill, script, args?, with?})--> SkillScriptTool::call
                                                                        (返回值由步骤 4 回填)
```

本步骤只出骨架，`call` 返回空实现（`ToolResult::ok` 占位），由后续步骤填充。

---

## 设计要点

1. **`skill` 用 enum 而非自由字符串**：与 `activate_skill` 对齐（D6 防幻觉），杜绝 LLM 传入任意目录路径；白名单第一源是「catalog 内的技能名」，而不是任意路径字符串。
2. **`names` 构造时快照**：复用 `activate_skill` 的现有模式——schema enum 需要静态值，构造时从 manager 取一次即可；运行时解析路径仍由 `ctx.skills`（manager）提供权威 `base_dir`。
3. **`read_only = false`**：脚本可能写 workspace 产物，属有状态工具，须串行调度（与 `run_script` 一致）。
4. **不标记 `produces_artifact`**：与 `run_script` 保持一致，产物登记沿用既有 write_file 产物三动作；脚本自身写文件不走产物管线（可后续扩展）。
5. **`with` 仅限 `.py` + uv**：Python 脚本统一经 `uv run --with <with>` 获得依赖沙箱，复用用户既有的 `uv` 工具链，避免污染全局 Python 环境。