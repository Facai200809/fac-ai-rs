//! activate_skill 工具——模型驱动激活技能（渐进式披露第二级）。
//!
//! 返回剥掉 frontmatter 的正文 + 资源清单，结构化包装便于模型区分；
//! `name` 参数 schema 用 enum 枚举全部技能名（防幻觉，决策 D6）。

use async_trait::async_trait;
use serde_json::json;
use std::sync::Arc;

use crate::agent::tool::{Tool, ToolContext};
use crate::shared::schema::chat::ToolResult;

use super::SkillManager;

/// 技能激活工具
///
/// - `name` 参数 schema 用 enum 枚举全部技能名（防模型幻觉不存在的技能）
/// - read_only = true：激活是幂等只读操作，可并行调度
/// - 激活执行经 `ToolContext.skills`（LoopEngine dispatch 前注入，决策 D3），
///   工具实例本身不持有 manager（全局共享实例避免持有会话态）
pub struct ActivateSkillTool {
    /// 技能名清单（构造时快照，用于 schema enum）
    names: Vec<String>,
}

impl ActivateSkillTool {
    /// 构造工具；manager 为空（catalog 空）时不调用本构造函数（决策 D7：不注册）
    pub fn new(manager: Arc<SkillManager>) -> Self {
        Self {
            names: manager.names(),
        }
    }
}

#[async_trait]
impl Tool for ActivateSkillTool {
    fn name(&self) -> &str {
        "activate_skill"
    }

    fn description(&self) -> &str {
        "激活指定技能，把该技能的完整指令与资源清单注入当前上下文。\
         当「可用技能」清单中的技能与当前任务匹配时，先调用本工具加载指令再执行。\
         调用后返回：<skill_content> 技能完整指令（必须遵守）、技能目录（技能文件的绝对路径）、\
         <skill_resources> 技能捆绑的参考文档/脚本等文件的相对路径清单。\
         后续读取技能文件（参考文档/脚本）用 read_file 或 ls_dir：path 填 workspace 相对路径 \
         .agents/skills/{技能名}/<资源相对路径>（如 .agents/skills/pptx/references/xxx.md），\
         或用返回的技能目录绝对路径拼接；运行技能自带脚本用 run_skill_script（script 填 scripts/ 下的文件名）。\
         已激活的技能重复调用只会返回“已加载”提示，无需重复激活。"
    }

    /// 参数 schema：name 枚举全部技能名
    fn schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "name": {
                    "type": "string",
                    "enum": self.names,
                    "description": "要激活的技能名（可从「可用技能」清单中选择）"
                }
            },
            "required": ["name"]
        })
    }

    /// 激活是幂等只读 → 并行 batch 调度
    fn read_only(&self) -> bool {
        true
    }

    async fn call(&self, args: serde_json::Value, ctx: &ToolContext) -> ToolResult {
        let name = match args.get("name").and_then(|v| v.as_str()) {
            Some(n) => n.to_string(),
            None => {
                return ToolResult::error("", "activate_skill 缺少 name 参数");
            }
        };

        // 防御：工具被注册但 ctx 未注入（如测试直接调用）
        let manager = match &ctx.skills {
            Some(m) => m.clone(),
            None => {
                return ToolResult::error("", "activate_skill 未接线（缺少技能管理器引用）");
            }
        };

        match manager.activate(&name) {
            Ok(act) if act.newly_activated => {
                let content = format!(
                    "<skill_content name=\"{}\">\n{}\n技能目录：{}\n技能内文件读取用 read_file/ls_dir：path 填 .agents/skills/{}/<资源相对路径>（如 .agents/skills/{}/references/xxx.md），或用技能目录绝对路径拼接。\n\n<skill_resources>\n{}\n</skill_resources>\n</skill_content>",
                    act.name,
                    act.body,
                    manager.root_dir(&act.name).display(),
                    act.name,
                    act.name,
                    act.resources
                        .iter()
                        .map(|r| format!("  <file>{r}</file>"))
                        .collect::<Vec<_>>()
                        .join("\n"),
                );
                ToolResult::ok("", content)
            }
            Ok(_) => ToolResult::ok("", format!("技能 {name} 已加载，直接按其指令执行即可，无需重复激活。")),
            Err(e) => ToolResult::error("", format!("激活技能失败：{e}")),
        }
    }
}
