# Skill 导入改造：zip 压缩包 + 异步队列

## Context（背景）

当前 gateway 的 skill 导入方式是 `POST /skill/upload`（multipart 传一组文件，`files[]` 含 `SKILL.md`），
且为**全同步**：在 handler 内一次性读完整文件体、校验白名单、解析 frontmatter、同名检查、写盘、落库后才返回。
见 [skill.rs L224-355](file:///Users/worker/Workspace/rust/fac-ai-rs/src/gateway/handler/business/skill.rs#L224-L355)。
痛点：大文件上传既占用请求线程/内存，又拖住整个请求。

目标（用户决策，未再澄清时按推荐方案执行）：

- 前端改为传**单个 zip 压缩包**，gateway 接收后先落盘并**立即返回一个 job\_id/状态**（`accepted`），
  解压 → 校验 → 落库落盘的耗时操作放到**后台异步执行**，不阻塞主进程与其他请求。

- 复用项目已成熟的 PG 队列 + worker 范式（与 `chat` 受理完全同构）。

- **替换**旧的多文件同步接口（`/skill/upload` 改为收单个 zip）。

依赖方向红线（必须遵守）：gateway 不得 import agent；worker 可以 import agent，但 worker 不得 import gateway。
故 frontmatter 解析 / 路径清洗 / 扩展名白名单 / name 校验全部放到 **worker 层**（gateway 上传只做 zip 后缀校验 + 落盘 + 入队）。

***

## 方案总览

```
前端 --zip--> POST /skill/upload (gateway, 快)
                   ├─ 校验 .zip
                   ├─ 落盘 {staging}/{job}.zip
                   └─ 插 skill_import_jobs (status=pending)
                   └─ 立即返回 {job_id, status:"accepted"}      <-- 响应即刻返回，不阻塞
前端 --轮询--> GET /skill/import/{job_id} (gateway, 快)
                   └─ 返回 pending/claimed/completed/failed + 结果

后台 worker 进程（独立或 Serve 随 gateway 启动）：
   循环 claim 到 pending 的 skill_import_jobs
   → spawn_blocking 解压 {staging}/{job}.zip
   → 安全校验(尺寸/条目/路径穿越/扩展名白名单)
   → 定位 SKILL.md → 解析 frontmatter → name 校验 → 同租户同名检查
   → 写入 {skills_dir}/{name}/ ，插 agent_skills 行
   → 标记 job completed(带 skill_name/file_count) / failed(带 error_message)
   → 清理 staging 与解压工作区
```

***

## 改动清单

### 1. 依赖：Cargo.toml 新增 `zip`

```toml
zip = "3"   # 同步解压 API，在 worker 中用 tokio::task::spawn_blocking 包裹避免阻塞
```

### 2. 配置：新增「导入 staging 目录」

文件：`src/shared/config/loader.rs`

- `AgentConfig` 新增字段：

  ```rust
  /// 技能导入临时目录（接收 zip 落盘 + 后台解压工作区），默认 ".skill-import-staging"
  #[serde(rename = "skill-import-staging", default = "default_skill_import_staging")]
  pub skill_import_staging: String,
  ```

- 新增 `fn default_skill_import_staging() -> String { ".skill-import-staging".into() }`
  （模式同 `default_skills_dir`，见 loader.rs L173-L176）。

### 3. AppState：注入 staging 目录

文件：`src/gateway/mod.rs`

- `AppState` 新增字段 `pub skill_import_staging: String`（含 doc 注释）。

- `AppState` 构造处注入 `skill_import_staging: cfg.agent.skill_import_staging.clone()`。

- worker 侧直接读 `cfg.agent.skill_import_staging`（worker 已持有 `AppConfig`），无需 AppState。

### 4. Entity：新增 `skill_import_jobs`

文件：新增 `src/shared/models/agent/skill_import_job.rs`，并在 `src/shared/models/agent/mod.rs` 登记。
用 `entity_base_with_tenant!` 宏（自动 id/created\_at/updated\_at/deleted\_at，雪花 ID，见 base.rs L92-L142）：

```rust
entity_base_with_tenant!("skill_import_jobs", {
    user_id: i64,                 // 发起人（owner）
    status: String,               // pending | claimed | completed | failed
    filename: String,             // 原始 zip 文件名
    staging_zip_path: String,     // 落盘 zip 绝对路径（worker 消费用）
    skill_name: Option<String>,   // 成功结果
    file_count: Option<i64>,      // 成功结果：文件数
    error_message: Option<String>,// 失败结果
    claimed_at: Option<i64>,
    completed_at: Option<i64>,
});
```

补齐 `Clone` derive（对比 agent\_skill entity）。

### 5. 迁移：建表

文件：新增 `src/migration/m20260903_000001_skill_import_jobs.rs`，在 `migration/mod.rs` 的 `migrations()` 注册。

- 参照 `m20260807_000003_agent_skills.rs`：`id` bigint 主键、`tenant_id`/`user_id` bigint、status/filename/路径 text、
  时间戳 4 固定字段。

- 建索引 `idx_skill_import_jobs_status`（status, created\_at），便于 `FOR UPDATE SKIP LOCKED` 领取。

### 6. gateway：重写上传 + 新增状态查询

文件：`src/gateway/handler/business/skill.rs`、`src/gateway/router.rs`、`src/shared/schema/skill.rs`

**a.** **`upload_skill`（保留独占 axum handler，多部件）**

- multipart 只收一个 `file`（必须 `.zip` 结尾，读入 Bytes）+ 可选 `description`（存放到 job 无字段则暂忽略，
  或入 job 前先解析——见下方说明）。

- 落盘到 `{staging}/{base::next_id()}.zip`（用雪花 ID 做文件名，避免路径注入）。

- 插入 `skill_import_jobs`（status=pending, filename=原始名, staging\_zip\_path=落盘路径, user\_id=auth.user\_id）。

- 立即返回 JSON `SkillImportAcceptResponse { job_id, status: "accepted" }`。

- **删除** gateway 本地已不再使用的 `parse_frontmatter / validate_skill_name / is_allowed_extension /
  sanitize_relative_path / ALLOWED_EXTENSIONS`（迁移到 worker 层），因 gateway 上传不再做深度解析。

> `description` 落地：由于解析在 worker 完成，前端给的 description 需随 zip 一起落到 worker。
> 方案：把 description 写入 job 行的 `description` 字段（在表格中补一个 `description Option<String>` 列），
> worker 最终优先用该值回填 `agent_skills.description`。若你不愿改表，可改为前端把 description 放进 zip 内
> 一个固定文件（如 `DESCRIPTION.txt`）。**计划默认采用「job 表加 description 列」**，改动最小且前端零侵入。

**b. 新增状态查询** **`GET /skill/import/{id}`**

- 以 Endpoint 方式在 `skill::group()` 中新增：
  `Endpoint::new("/import/{id}", "GET", "查询技能导入任务状态", ...)`
  （模式同现有 `/{id}` detail，见 skill.rs L53-L58）。

- handler：`req.auth()` 校验 tenant\_id 归属 → 读 `skill_import_jobs` by id → 返回
  `SkillImportStatusDto { job_id, status, skill_name, file_count, error_message }`。
  completed/failed 时填充结果字段。

**c. schema/skill.rs 新增 DTO**

```rust
#[derive(...ToSchema)]
pub struct SkillImportAcceptResponse { pub job_id: SnowflakeId, pub status: String }
#[derive(...ToSchema)]
pub struct SkillImportStatusDto {
    pub job_id: SnowflakeId, pub status: String,
    pub skill_name: Option<String>, pub file_count: Option<u64>,
    pub error_message: Option<String>,
}
```

**d. router.rs OpenAPI 存根**

- `skill_upload_doc`：更新描述为「上传 zip 技能包（multipart `file`），异步受理，立即返回 job\_id」，
  responses 增加 `200 body = SkillImportAcceptResponse`。

- GET import 状态由 Endpoint 框架自动生成文档，无需存根。

### 7. worker：消费 skill\_import\_jobs

文件：新增 `src/worker/skill_import.rs`；修改 `src/worker/mod.rs`、`src/worker/job.rs`

**`worker/skill_import.rs`（核心，全部校验在此层）**

- 队列操作（镜像 job.rs 范式）：

  - `claim_pending_skill_import(db)`：`UPDATE skill_import_jobs SET status='claimed', claimed_at=now
    WHERE id=(SELECT ... status='pending' AND deleted_at IS NULL ORDER BY created_at ASC LIMIT 1 FOR UPDATE SKIP LOCKED) RETURNING *`。

  - `complete_skill_import(db, job_id, skill_name, file_count)` / `fail_skill_import(db, job_id, err_msg)`。

  - `reset_stale_skill_import(db)`：`status='claimed' AND claimed_at < now-1800s` → failed（镜像 job.rs STALE 逻辑）。

- 纯校验函数（自 gateway 迁移并扩展）：

  - `sanitize_relative_path`（防 `../`/绝对路径穿越）、`is_allowed_extension` + `ALLOWED_EXTENSIONS`、
    `validate_skill_name`、`parse_frontmatter`。

- `execute_skill_import(cfg, db, job)` 主流程：

  1. `zip::ZipArchive::new(File::open(staging_zip_path))`——包在 `tokio::task::spawn_blocking`。
  2. 安全解压约束（zip-bomb 防护）：解压总大小上限（如 200MB）、条目数上限（如 1000）、拒绝符号链接、
     每个解出条目经 `sanitize_relative_path` 清洗后落盘，目标目录 = `{staging}/{jobid}/`。
  3. 定位 `SKILL.md` → `parse_frontmatter` → `validate_skill_name` → 同租户同名检查(`agent_skills`, tenant\_id 匹配)。
  4. 写最终技能到 `{skills_dir}/{name}/`，插 `agent_skills` 行（字段对齐旧 upload 的 ActiveModel：source="tenant",
     trust\_level="medium", enabled=true, description 优先取 job.description）。
  5. `complete_skill_import`（带 skill\_name/file\_count）；任一步失败→`fail_skill_import`（带具体错误）。
  6. 无论成败清理 `{staging}/{jobid}.zip` 与解压工作区（失败仅记 warn，不阻断完成/失败标记）。

- 错误区分：**校验类失败**（缺 SKILL.md、frontmatter 非法、name 非法、同名已存在、超限制）记为 job failed 并给出
  清晰错误（前端可直接展示）；**预期外 IO/DB 错误**同样 fail 并记录，便于排查。

**`worker/mod.rs`**

- async\_main 启动时增加 `skill_import::reset_stale_skill_import(&db)?`。

- 主循环 claim 调度：先 `claim_pending_job`，若无再 `claim_pending_skill_import`，命中即 spawn；
  permit 语义保持（空闲才 claim），复用现有 semaphore 并发控制与优雅退出。

**`worker/job.rs`**：不强行并入 reset\_stale\_state（避免 run\_job 关注点混杂），skill\_import 的 stale 重置独立在
`skill_import::reset_stale_skill_import`。

### 8. 契约 / 决策文档（facai-contract / facai-decision，实现后补）

- 本改动属契约级：`spec/api-contract.md`（skill upload 语义由多文件同步 → zib 异步 + job\_id 轮询）与
  `spec/database-contract.md`（新增 skill\_import\_jobs 表）需同步。

- 新建 ADR（facai-decision）记录「skill 导入改为 zip 异步队列」设计决策。

- 完成后用 facai-contract 检查契约同步、发现 WARN 按最新语义更新 spec/。

***

## 关键复用

- PG 队列消费者范式：`src/worker/job.rs` 的 claim（FOR UPDATE SKIP LOCKED）、`worker/mod.rs` 主循环、semaphore + 优雅退出。

- Entity 基建：`entity_base_with_tenant!` 宏（base.rs）、`operator::insert` / `reader::one`、`base::now_millis` / `next_id`。

- Endpoint 框架新增 GET 查询接口：skill::group() 现有 `/{id}` 端点写法。

- 迁移模板：`m20260807_000003_agent_skills.rs`；迁移注册列表 `migration/mod.rs`。

- 集成测试 setup（真实 PG）：`src/test/integration/worker_smoke.rs`；登记入口 `src/test/integration/mod.rs`。

## 测试

- **单元测试**（worker/skill\_import.rs 内 `#[cfg(test)]`）：sanitize\_relative\_path（穿越/绝对/正常）、
  is\_allowed\_extension（白名单/非白名单）、validate\_skill\_name（合法/非法边界）、parse\_frontmatter（正常/缺 name/未闭合）。

- **集成测试**：新增 `src/test/integration/skill_import_smoke.rs` 并在 `mod.rs` 登记，覆盖：

  1. 上传 zip（含合法 SKILL.md）→ 入队 → 手动 claim → execute → job completed 且 `agent_skills` 落库。
  2. 上传缺 SKILL.md 的 zip → execute → job failed 且错误信息非空。
  3. 同租户同名重复导入 → failed。
     用 `zip` crate 在测试内存构造小 zip fixture；后续按 worker\_smoke.rs 的 DB setup/清理惯例执行。

## 验证（端到端）

1. `cargo build` 通过；`cargo test --lib -- integration::*` 全绿。
2. `cargo run -- serve`（或分别 `gateway` + `worker`），数据库执行迁移 `cargo run -- migration`。
3. 造一个含 `SKILL.md` 的目录→压缩为 `demo.zip`，`curl -F file=@demo.zip POST /skill/upload`
   → 应返回 `{job_id, status:"accepted"}` 且**立即返回**。
4. `curl GET /skill/import/{job_id}` → 短暂后应为 `status=completed`，且 `GET /skill/list` 出现该技能、
   `{skills_dir}/{name}/` 目录落盘。
5. 传缺 SKILL.md 的 zip → 轮询到 `status=failed` 且 error\_message 明确。
6. 最后 `facai-selfcheck` 自动订正合规性问题，`facai-contract` 同步 spec/。

## 待确认的取舍（默认已选，可按需调整）

- 异步载体=**PG 队列 + 独立 worker**（持久化/多实例安全/可查进度，与 chat 一致）。若想最小改动可退回
  gateway 进程内 tokio::spawn，但会丢持久化与跨实例能力。

- 上传语义=**替换**旧多文件同步接口，`/skill/upload` 改收单个 zip。

- description 传递=**job 表加 description 列**（前端零侵入）。

