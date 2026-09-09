//! 内置技能种子——随部署产物提供的平台通用技能。
//!
//! 以常量形式内嵌，启动时幂等落盘到 `{skills_root}/builtin/`，
//! 保证纯内存模式也能使用（无需部署拷贝步骤）。
//! 落盘后 loader 统一走目录扫描，无"内置特判路径"。

use std::path::Path;

use tokio::io::AsyncWriteExt;

/// 内置技能种子定义
pub struct BuiltinSkillSeed {
    pub name: &'static str,
    pub description: &'static str,
    pub body: &'static str,
    /// (相对路径, 内容) 捆绑资源
    pub scripts: &'static [(&'static str, &'static str)],
}

/// 内置技能清单（平台通用能力，随部署产物提供）
pub const BUILTIN_SKILLS: &[BuiltinSkillSeed] = &[
    BuiltinSkillSeed {
        name: "data-analysis",
        description: "对 CSV/JSON 数据做聚合统计与摘要生成。当用户要求分析数据、统计汇总、生成数据摘要时使用。",
        body: "\
# 数据分析

## 步骤
1. 用 run_script_by_deno 执行 scripts/aggregate.ts 对数据聚合统计
2. 用 read_file 读取聚合结果文件
3. 向用户输出结构化摘要（总数、均值、Top N）

## 边界情况
- 数据量超过 10MB 时先抽样再聚合
- 聚合脚本只读输入文件，输出写到 workspace 内新文件
",
        scripts: &[(
            "scripts/aggregate.ts",
            "// 数据聚合示例：读入 data.csv，按首列分组计数，输出 summary.json\n\
             const input = Deno.args[0] ?? \"data.csv\";\n\
             const output = Deno.args[1] ?? \"summary.json\";\n\
             const text = await Deno.readTextFile(input);\n\
             const lines = text.trim().split(\"\\n\");\n\
             const header = lines[0];\n\
             const rows = lines.slice(1);\n\
             const counts: Record<string, number> = {};\n\
             for (const row of rows) {\n\
               const key = row.split(\",\")[0] ?? \"\";\n\
               counts[key] = (counts[key] ?? 0) + 1;\n\
             }\n\
             const summary = { header, total: rows.length, counts };\n\
             await Deno.writeTextFile(output, JSON.stringify(summary, null, 2));\n\
             console.log(`聚合完成：共 ${rows.length} 行，结果写入 ${output}`);\n",
        )],
    },
];

/// 幂等落盘：内置技能目录缺失时创建并写入种子文件（已存在则跳过）
///
/// - 根目录：`{skills_root}/builtin/`（调用方传 builtin 目录本身）
/// - 不覆盖已存在文件（用户可能改了内置技能，覆盖会丢改动）
/// - 返回落盘（或已存在）的技能目录列表
pub async fn ensure_builtin_skills(root: &Path) -> anyhow::Result<Vec<std::path::PathBuf>> {
    let mut dirs = Vec::new();
    for seed in BUILTIN_SKILLS {
        let dir = root.join(seed.name);
        let skill_md = dir.join("SKILL.md");
        if !skill_md.exists() {
            tokio::fs::create_dir_all(&dir).await?;
            // 种子只含正文，落盘时拼接 frontmatter（name/description 是解析必需元数据）
            let full = format!(
                "---\nname: {}\ndescription: {}\n---\n{}",
                seed.name, seed.description, seed.body
            );
            write_file(&skill_md, &full).await?;
        }
        for (rel, content) in seed.scripts {
            let file = dir.join(rel);
            if !file.exists() {
                if let Some(parent) = file.parent() {
                    tokio::fs::create_dir_all(parent).await?;
                }
                write_file(&file, content).await?;
            }
        }
        dirs.push(dir);
    }
    Ok(dirs)
}

/// 写文件（原子性：先写临时文件再改名，避免半截文件）
async fn write_file(path: &Path, content: &str) -> anyhow::Result<()> {
    let tmp = path.with_extension("tmp");
    let mut f = tokio::fs::File::create(&tmp).await?;
    f.write_all(content.as_bytes()).await?;
    f.flush().await?;
    drop(f);
    tokio::fs::rename(&tmp, path).await?;
    Ok(())
}
