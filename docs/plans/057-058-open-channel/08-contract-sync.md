# 步骤 08：行为契约同步与对外交付文档

> 文件：`spec/auth-contract.md`、`spec/api-contract.md`、`spec/database-contract.md`、`spec/migration-contract.md`、`DEPLOYMENT.md`、`docs/external/open-channel-integration-guide.md`（新增）
> 依赖：步骤 01–07（契约不能声称尚未实现的行为）

---

## 目标

把前七步实际实现的行为写成契约，并按 `coding-rule.md` §12 完成「必须检查」场景的同步——本计划触及 `shared/models`、`shared/schema`、`gateway/handler`、`gateway/middleware` 四类**全部**属于必须检查的目录。

---

## 逐份改动清单

### 1. `spec/auth-contract.md`

| 位置 | 改动 |
|---|---|
| §1 JWT 生命周期 → 签发 | 补：`issue_token` 要求 `AppState.jwt_secret` 为 `Some`，为 `None` 时返回 `Err`（本进程不承载 JWT 通道） |
| §3 白名单放行 → 公开路径表 | 补 `/open/v1/health`（开放面健康检查，独立于 `PUBLIC_PATHS` 常量——它在 open 进程里由「不施加鉴权层」实现，而非白名单） |
| §4 AuthUser 注入 | 补：`AuthUser` 有**两个来源**（JWT 通道 / 租户 key 通道），下游 handler 无法也无需区分 |
| **§5 新增小节「租户 key 通道（ADR-057）」** | 头契约（`X-Tenant-Key: <key_id>.<secret>` / `X-External-User-Id` 必填 / `X-External-User-Name` 可选）、校验流程 8 步、所有失败一律 401 且不可区分、`role` 恒 `User` 的理由、`external_auto_provision` 开关语义 |
| **§5 新增小节「外部身份与影子账号（ADR-058）」** | 影子账号模型、`kind` 与 `role` 正交、不可登录性为显式规则（且**必须早于密码校验**）、影子用户名命名空间 `ext__{tenant}__{app}__{external}`（以 `__` 分段）、`app_id` 由 FacAI 生成、`external_user_id` 规范化（禁 `__`、限长 200、`.` 放行）、管理端列表过滤 `kind = platform`、**开户审计为结构化日志且不落 DB**（ADR-058 负面后果 2 的缓解项之一，见 README 偏差表 #4） |
| **§5 新增小节「管理面过滤与写路径守卫」** | `GET /user/list` 强制 `kind = platform`（ADR-058 决策 10）；**`PUT` / `DELETE /user/{id}` 同样恒定过滤 `kind = platform`**——外部影子身份不可被管理面改写（会被提权到管理角色，命中 `/media` 管理员豁免）或删除（软删会让该外部身份永久失效，ADR-058 决策 3 / 负面后果 1，见 README 偏差表 #5）；说明这是「记得做」的约束而非机制保证；`GET /user/{id}` 仍可查影子行（只列表隐藏） |
| **§5 新增小节「key 的签发与审计」** | 一次性显示 / 只存哈希 / 不可找回 / 无原地重置；**审计为结构化日志（不落 DB）**——本项对应 README 偏差表 #2 |
| §8 角色鉴权 → 路径前缀表 | 补 `/app-key` → 超级管理员 + 租户管理员；**并移除该文件对应的 `// selfcheck:ignore-contract`**（`middleware/auth.rs`） |
| **新增「§ 进程角色与配置裁剪（ADR-057）」** | `ProcessRole` 五角色；`OpenGateway` 的三条专属校验（含**反向检查**：持有 jwt-secret 即拒绝启动）；open 进程不持 `skills_dir` 的解释（**功能面而非密钥面**，对应 README 偏差表 #1） |
| **新增「§ 开放面隔离（ADR-057 决策 3/6/8）」** | 「不挂载」而非「过滤」的机制、「保留 `role_auth` 作兜底」的语义、open 不挂 Swagger 的理由、open 与 workspace 共享 |

### 2. `spec/api-contract.md`

| 位置 | 改动 |
|---|---|
| §5 端点清单 → 用户管理 | 补 `GET /user/list` 的过滤语义（`kind = platform`）与 `User` DTO 新增 `kind` 字段 |
| §5 → **新增「租户 key 管理（`/app-key`）」** | 4 个端点表 + `AppKeyCreated` / `AppKey` 的字段差异说明（**类型即契约**：列表结构上不可能含 secret）+ 租户归属规则（TenantAdmin 限本租户 / SuperAdmin 任意，越权 403）+ `app_id` 复用语义 + 无 `DELETE` 的理由 |
| §5 → **新增「开放通道（`/open/v1`）」** | ① 8 个端点表（与 `OPEN_ENDPOINTS` 逐条对齐）；② 前缀与内部通道的路径映射；③ 鉴权头；④ **与内部通道的差异清单**：前缀、鉴权方式、**无 Swagger/`/api-docs`**、健康检查在 `/open/v1/health`；⑤ 说明开放子集不含 `Update` / `Delete`（决策 10）、不含 `agent` 列举（决策 17） |
| §5 → 对话管理 `/conversation` | 补一句：同一份作用域声明同时服务于内部与开放两条通道（**开放通道不新增归属判定路径**） |
| §6 DTO 剥离保证 | 补：`AppKey` **MUST NOT** 含 `secret` / `secret_hash`；`AppKeyCreated` 是唯一含明文 secret 的响应 |
| §8 OpenAPI 文档 → 离线生成 | 补 `fac gen-doc --profile open`：输出 `/open/v1` 前缀的开放子集 spec，交付外部平台；open 进程**不挂** Swagger |
| **新增「§ 外部平台接入头契约」** | `X-Tenant-Key` / `X-External-User-Id` / `X-External-User-Name` 的头名**固定不可配**（契约稳定性优先于配置灵活性——配置可改会让「文档说的头」与「实现接受的头」漂移） |

### 3. `spec/database-contract.md`

| 位置 | 改动 |
|---|---|
| §4 多租户隔离 → 隔离保证 | 第 3 条「`View::Detail` / `Update` / `Delete` 当前**不强制** tenant_id 过滤，未来 SHOULD 补充」→ **改为已实现**（ADR-059 批一） |
| §5 表清单 → system 模块 | `sys_users` 业务字段补 `kind`；新增两行：`sys_tenant_keys`、`ext_user_identities` |
| §5 → 新增小节「`sys_users.kind` 值域」 | `platform` / `external`；`NOT NULL DEFAULT 'platform'`（存量行自动归类，无回填）；外部身份恒 `role = user` |
| §5 → 新增小节「`sys_tenant_keys` 值域」 | `status` ∈ `active` / `disabled`；`expires_at` 为毫秒时间戳；**不设 `last_used_at`**（热路径写放大，见步骤 05 设计要点 3） |
| §6 索引清单 | 从 33 条更新为 **38 条**（精确计数以实现为准）：新增 `sys_tenant_keys` 2 条、`ext_user_identities` 3 条；补 `sys_users` 的既有索引是否受 `kind` 影响（答：不影响，本期不为 `kind` 建索引——管理端过滤是全表扫描的列表查询，`kind` 选择度极低，建索引收益为负） |
| §6 → 部分唯一索引说明段 | 补 `uk_tenant_keys_key_id`、`uk_ext_user_identities_app_external` |

### 4. `spec/migration-contract.md`

| 位置 | 改动 |
|---|---|
| §4 当前迁移清单 | 追加两行（`m20260928_000001` / `m20260928_000002`），格式对齐既有条目 |
| §4 末尾 → 新增两个小节 | 「增量迁移（m20260928_000001）」：`sys_users` 加 `kind` + `ext_user_identities` 建表 + 3 索引；「增量迁移（m20260928_000002）」：`sys_tenant_keys` 建表 + 2 索引 |

### 5. `DEPLOYMENT.md`

| 位置 | 改动 |
|---|---|
| §1 形态总览 | 新增一行：**单机三进程**（gateway + worker + **open-gateway**）——同宿主，共享 DB / Redis / workspace |
| §2.1 进程与托管 | 说明 open 进程的独立配置文件（`config.open.toml`）与独立监听（`[open]` 段），以及 `scripts/deploy.sh` 是否纳入 open 进程（实现时确认，若纳入须同步 `deploy/run/*.pid` 与日志路径） |
| §2.2 依赖组件 → workspace | 明确 **open-gateway 也在共享 workspace 的行列里**（它写 `uploads/`、读产物） |
| §3.2 分机 → 核心结论 | 补一句：open 进程的密钥面收敛（决策 7）在**同宿主**形态下依然有效——收敛的是**进程内存**，不是物理机 |
| §4.1 配对形态表 | 保持（备查）；§4.4 的推演结论不变 |
| §5 检查清单 | 补充：`[open]` 段的 host 必须绑公网网卡 / `0.0.0.0`；`[gateway] host` 必须绑内网或 `127.0.0.1`（ADR-057 决策 8：让「不对公网开放」成为配置层保证） |

### 6. `docs/external/open-channel-integration-guide.md`（新增，交付物）

外部平台集成方看的文档，与内部 `frontend-integration-guide.md` 并列。内容：

1. **接入前准备**：从 FacAI 管理侧获取 `key_id` / `secret`（**仅显示一次**）与 `app_id`、要调用的 `agent_id`
2. **认证方式**：三个头的格式与语义；secret 泄露处置（联系管理侧新建一把并禁用旧的）
3. **完整调用序列**：`POST /open/v1/conversation/create` → `GET /open/v1/chat/stream` 订阅 → `POST /open/v1/chat` 发送 → 消费 SSE 事件 → `GET /open/v1/media/...` 取产物
4. **会话标识**：`conversation_id` 由 FacAI 签发，**外部平台必须自行持久化**（ADR-058 决策 9）；丢失兜底路径是 `GET /open/v1/conversation/list`
5. **边界与限制**：只能看到自己 `X-External-User-Id` 名下的会话；`Update` / `Delete` 不可用；`agent` 列举不可用；`agent_id` 必填（ADR-057 决策 17）
6. **错误码**：401（认证失败，不可区分原因）/ 404（不可见或不存在，同码）/ **405（方法未开放，如会话的 `PUT`/`DELETE`——路径存在、方法未注册，与 404 语义不同，订正于 2026-10-08）** / 422（参数）
7. **单进程架构提示**：建议外部平台**后端**调用，**严禁**前端直连（ADR-057 负面后果 2 的信任假设）

---

## 验收

```bash
# 逐份核对：契约里提到的每个行为都能在代码里找到
cargo run -- gen-doc -o /tmp/full.yaml
cargo run -- gen-doc --profile open -o /tmp/open.yaml

bash .workbuddy/skills/facai-selfcheck/scripts/selfcheck.sh    # 契约同步检查 + 编译
```

- [ ] selfcheck 的「行为契约同步」检查项**无 FAIL**（`gateway/handler/` 变更须有 `spec/api-contract.md` 的 diff）
- [ ] `middleware/auth.rs` 的 `// selfcheck:ignore-contract` 已移除，且该文件在本次 diff 中
- [ ] `spec/api-contract.md` 的开放端点表与 `OPEN_ENDPOINTS` **逐条一致**（人工比对 8 条）
- [ ] `spec/database-contract.md` §6 索引条数已更新且与实际迁移一致
- [ ] 契约中不再残留「`View::Detail` 不强制 tenant_id」之类的过期表述
- [ ] `docs/external/open-channel-integration-guide.md` 可独立成篇交付（不含内部实现细节与内部路径）
