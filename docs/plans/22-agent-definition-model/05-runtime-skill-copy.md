# 步骤 05：Skill 运行时拷贝进 conversation 沙箱（跟随式更新）

> 文件：`src/agent/external/agentdef/mod.rs`（增 `materialize_skills`）
> 依赖：[步骤 04](./04-agentdef-assembly-query.md)（拿到 SkillMeta 原本位置）
> 契约：spec/agent-contract.md §12.3（运行时拷贝 / 跟随式更新 / 审计元数据保留）

---

## 目标

把 agent 绑定 skill 的**原本**（`base_dir`，可能属其他租户/owner）在每次 run 拷贝进当前 conversation 沙箱 `workspace/{conversation_id}/.agents/skills/<name>/`，并返回以沙箱路径为 `base_dir` 的新 SkillMeta 集，供 `SkillManager` 从沙箱加载。

---

## 模块结构

```
src/agent/external/agentdef/mod.rs
   ├─ resolve_def()        （步骤 04）
   └─ materialize_skills(session_workspace, &[SkillMeta]) -> anyhow::Result<Vec<SkillMeta>>
```

---

## 核心定义

```rust
/// 将绑定 skill 原本拷贝到 conversation 沙箱 `.agents/skills/{name}/`，
/// 返回沙箱路径 base_dir 的 SkillMeta 集（装配方用它构建 SkillManager）。
///
/// - 目标目录：`{session_workspace}/.agents/skills/{name}/`
/// - 每次 run 全程覆盖拷贝（ADR-031 跟随式更新）：源比目标新 → 覆盖；目标多余 → 清理
/// - 拷贝整个 skill 目录（SKILL.md + 捆绑资源），保证 activate 后相对路径可用
/// - 写一个 `source.json`（{owner_user_id, visibility, author, original_base_dir}）供审计留痕
pub async fn materialize_skills(
    session_workspace: &std::path::Path,
    skills: &[SkillMeta],
) -> anyhow::Result<Vec<SkillMeta>> {
    let out_dir = session_workspace.join(".agents").join("skills");
    let mut out = Vec::with_capacity(skills.len());
    for meta in skills {
        let src = PathBuf::from(&meta.base_dir);
        let dst = out_dir.join(&meta.name);
        fs_ensure_replaced(src, &dst).await?;          // 全量镜像目录
        write_source_meta(meta, &dst.join("source.json")).await?;
        out.push(SkillMeta { base_dir: dst, ..meta.clone() }); // location 由 base_dir 派生
    }
    Ok(out)
}
```

---

## 调用关系

```
resolve_def(db, agent_id) → Vec<SkillMeta>{base_dir=原本路径}
        ↓
materialize_skills(session.workspace, metas)
        ↓  dst = workspace/conv-{id}/.agents/skills/{name}/
   build SkillManager(materialized metas)（步骤 07 传参）
        ↓
   SkillManager.activate() 从沙箱路径读 SKILL.md / 资源
```

---

## 设计要点

1. **跟随式更新 = "全量镜像 + 源覆盖目标"**（ADR-031 采纳默认值）：不存在版本号比对，直接把原本目录镜像到沙箱、同名覆盖、多余清理。语义简单、可预期："订阅方下次运行 = 原作者当前版"。附带好处：不引入 diff/版本管理成本。
2. **拷贝整目录而非仅 SKILL.md**：ADR 措辞是"拷贝 skill 到 `.../skills/{name}/skill.md`"，但 skill 的 `list_resources` 与 activate 会读目录内捆绑资源；只拷 SKILL.md 会让相对路径失效。故落实为镜像整个 skill 目录，`SKILL.md` 恰好位于目标根。此项记录为实现细节决策。
3. **`source.json`（审计留痕）**：拷贝同时写元数据，token 不落原文、仅记录出处（owner/author/visibility/原本路径）。该文件位于 conversation 沙箱内，敏感度高，字段仅含元数据不拷贝密钥类内容。
4. **沙箱绑 conversation 不绑 owner**（ADR-031 §12.3）：目标路径只依赖 `session_workspace`（`conv-{conversation_id}`），天然 per-conversation 隔离，与现有 Session.workspace 派生一致。
5. **失败策略**：单个 skill 拷贝失败（原本被删/无权限读）→ `warn` 跳过该项并继续；若全部失败则装配视为无绑定 skill（不阻断 agent 启动），对齐 skill 装配"增强能力不阻断"。