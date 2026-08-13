# 计划 18：Skill 与 MCP 的 Gateway API 管理

> **决策依据**：[ADR-024](../../../decisions/024-skill-mcp-gateway-api-management.md)
>
> **目标**：在 Gateway HTTP API 层增加 Skill 与 MCP 的管理接口；Skill 存储迁移至项目根目录 `skills/`（平铺）；上传文件白名单校验；移除 Git URL 远程安装路径。

---

## 架构总览

```
src/
├── shared/
│   ├── auth/
│   │   └── mod.rs                    ← +encrypt_secret / decrypt_secret（从 mcp_store 下沉）
│   ├── schema/
│   │   ├── skill.rs                  ← +SkillApiDTO / CreateSkillRequest / SkillFileUploadResponse
│   │   └── mcp.rs                    ← +McpApiDTO / CreateMcpRequest / UpdateMcpRequest / McpToolListResponse
│   └── config/
│       └── loader.rs                 ← +skills_dir 配置项；移除 skill_remote_enabled
├── agent/external/
│   ├── skill/
│   │   ├── store.rs                  ← 路径引用更新（skills_root → 根目录 skills/）
│   │   ├── loader.rs                 ← 扫描路径更新；移除 scan_workspace_dir
│   │   ├── builtin.rs                ← 落盘路径更新
│   │   ├── remote.rs                 ← ✗ 删除（移除 Git URL 安装）
│   │   └── mod.rs                    ← 移除 remote 模块登记
│   └── mcp/
│       └── store.rs                  ← encrypt/decrypt 改调 shared::auth
├── gateway/handler/business/
│   ├── skill.rs                      ← 新增：Skill 管理 API handler
│   └── mcp.rs                        ← 新增：MCP 管理 API handler
├── gateway/handler/business/mod.rs   ← +pub mod skill; +pub mod mcp;
├── gateway/router.rs                 ← 注册 skill / mcp namespace
└── cli/
    ├── skill.rs                      ← 移除 Git URL 分支；路径更新
    └── mod.rs                        ← 无变化
```

---

## 步骤索引

| 步骤 | 文件 | 内容摘要 | 依赖 |
|------|------|---------|------|
| 1 | [01-shared-infra.md](./01-shared-infra.md) | 加密函数下沉 shared/auth + API DTO 定义 + multipart feature + 配置项 | 无 |
| 2 | [02-skill-storage-migration.md](./02-skill-storage-migration.md) | Skill 存储从 workspace/skills 迁移至根目录 skills/（平铺） | 1 |
| 3 | [03-remove-git-install.md](./03-remove-git-install.md) | 移除 Git URL 远程安装（remote.rs + CLI 分支 + 配置项） | 2 |
| 4 | [04-skill-gateway-api.md](./04-skill-gateway-api.md) | Skill Gateway API：list / detail / upload / delete / enable / disable | 1, 2, 3 |
| 5 | [05-mcp-gateway-api.md](./05-mcp-gateway-api.md) | MCP Gateway API：list / detail / add / delete / enable / disable / inspect | 1 |
| 6 | [06-router-contract-verify.md](./06-router-contract-verify.md) | 路由注册 + 契约同步 + 编译验证 | 4, 5 |

---

## 依赖关系图

```
步骤 1（共享基础设施）
  ├──→ 步骤 2（存储迁移）
  │       └──→ 步骤 3（移除 Git URL）
  │               └──→ 步骤 4（Skill API） ──┐
  └──→ 步骤 5（MCP API） ──────────────────────┤
                                                ↓
                                    步骤 6（路由 + 契约 + 验证）
```

- 步骤 4 和 5 可并行（分别处理 skill 和 mcp，互不依赖）
- 步骤 2、3 必须串行（都修改 agent/external/skill/）

---

## 约定

- **依赖方向**：gateway → shared（红线）；gateway 不 import agent 层代码
- **Skill CRUD**：gateway handler 直接操作 `agent_skill::Entity`（通过 `shared::db` 泛型方法），与 memory handler 先例一致
- **MCP CRUD**：同上，操作 `agent_mcp_server::Entity`
- **加密**：MCP 密钥加密/解密统一调 `shared::auth`（步骤 1 下沉）
- **文件上传**：axum multipart（Cargo.toml 启用 feature）
- **上传白名单**：md / json / xls / xlsx / ppt / pptx / doc / docx / ts / html
- **Skill 文件夹名**：skill name（同名 DB 层拒绝）
- **路径常量**：根目录 `skills/`（配置项 `skills-dir`，默认 `"skills"`）
