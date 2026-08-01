---
trigger: always_on
---

# MAS 编码规则

> 本规则始终生效。编写或修改任何 `.rs` 文件前，必须遵守以下全部指令。
> 架构背景详见 `ARCHITECTURE.md`；本文件是落地到代码层的可执行约束。

---

## 1. 依赖方向（红线）

判定口诀：`use crate::` 路径只能往下走，禁止反向。

**禁止的 import，出现即视为违规：**
- `shared/` 内不得出现 `use crate::agent` / `crate::gateway` / `crate::worker` / `crate::cli`。
- `shared/config`、`shared/schema`、`shared/logger` 三个叶子模块之间不得互相 import。
- `shared/models/` 不得 import `shared::db::*`；Entity 只描述结构，不含查询逻辑。
- `shared/db/` 不得 import `shared::models::*`；查询层用泛型 `E: EntityTrait`，不绑定具体 entity。
- `agent/` 不得 import `gateway` 或 `worker`；应用层模块之间只经接口/channel 协作。

**允许的依赖方向（仅此白名单）：**
```
main.rs → cli, shared::logger
cli → agent, gateway, worker, shared
agent → shared
gateway → shared, agent(仅接口)
worker → shared, agent(仅接口)
shared::db → shared::config, shared::schema
shared::models → shared::models::base（仅内部）
```

## 2. import 与模块可见性

- 跨模块一律绝对路径：`use crate::shared::config::loader::AppConfig;`，禁止 `use super::super::...` 的多级相对跳跃。
- 模块内部可用 `super::` 或 `crate::shared::models::base::*`。
- 新增子模块必须在对应 `mod.rs` 中 `pub mod xxx;` 登记，未登记的文件不得被引用。
- 内部实现细节不要 `pub`；`mod.rs` 决定对外可见面。
- 新增的 `use` 引入了 crate 外依赖时，确认 `Cargo.toml` 已声明（optional 依赖需配 feature）。

## 3. Feature 门控

- 引用 `shared::db` 或 `shared::models` 的代码，必须处于 `#[cfg(any(feature = "gateway", feature = "worker"))]` 门控下。
- `sea-orm`、`redis`、`axum` 等 gateway/worker 专用 crate 的使用，同样必须在对应 feature 门控下。
- `agent` 是 default feature，核心逻辑不得依赖任何 optional crate。

## 4. 错误处理与日志

- 默认返回 `anyhow::Result<T>`；gateway handler 使用 `Result<Res, ApiError>`（见 `gateway/handler/error.rs`），通过 `From` 自动转换底层错误。
- 错误向上传播用 `?`，不要用 `.unwrap()` / `.expect()` 处理可能失败的操作（测试代码除外）。
- 日志用 `tracing` 宏（`info!` / `warn!` / `error!` / `debug!`），不要用 `println!`（CLI 占位输出除外）。
- 日志中涉及连接串、密钥等敏感信息时，不要打印完整明文。

## 5. Entity / 数据库约定

- 新建 sea-orm Entity 必须使用 `models/base.rs` 的宏：
  - 普通表用 `entity_base!("table_name", { ... })`。
  - 多租户表用 `entity_base_with_tenant!("table_name", { ... })`，自动包含 `tenant_id`。
- Entity 固定字段：`id: i64`（雪花 ID）、`created_at: i64`、`updated_at: i64`、`deleted_at: Option<i64>`（软删除）。
- ID 生成调用 `base::next_id()`，时间戳调用 `base::now_millis()`，不要自行 `chrono` 或随机数。
- 查询逻辑放 `shared/db/`（`reader` 查询、`operator` 增删改），调用方组合 entity + db 泛型方法。
- 单条用 `reader::one`，全量用 `reader::all`，分页用 `reader::list`（入参 `Pagination`，返回 `PaginatedResult`）。

## 6. 数据结构 / DTO

- API 请求响应体、枚举、分页结构等放 `shared/schema/`，与 `models/`（数据库 Entity）严格分离。
- `schema/` 内结构体 derive `Serialize` / `Deserialize`（按需），不含数据库逻辑。
- TOML 配置字段是 kebab-case（如 `max-concurrency`），Rust 字段是 snake_case，用 `#[serde(rename = "...")]` 映射。

## 7. 配置

- 配置由入口处加载一次：`AppConfig::from_file(...)?` 后立即 `cfg.validate()`。
- `validate()` 对非法配置直接 `exit(1)`，业务代码只接收已校验的 `&AppConfig` 或其子结构。
- 业务模块不得自行读文件或重新解析配置。
- 新增配置字段时，同步更新 `config.toml`、`config.example.toml`、`loader.rs` 结构体与 `validate()` 校验逻辑，三处缺一不可。

## 8. 注释与命名

- 注释用中文，与现有代码风格保持一致。
- 公开函数必须有 `///` 文档注释，说明用途和关键参数。
- 模块级 `//!` 注释描述该文件/模块职责。
- 命名遵循 Rust 惯例：类型 PascalCase、函数变量 snake_case、常量 UPPER_SNAKE_CASE。

## 9. 复用与代码组织

- **能复用的绝不重新造轮子**：优先复用项目已有代码和标准库，避免重复实现已存在的功能。
- **复杂功能先调研社区方案**：引入新依赖前，先确认 crates.io 是否已有成熟、维护活跃的 crate，实在没有才考虑自己实现。
- **决定自己造轮子必须有充足理由**：在 commit / PR 说明中给出明确依据（如「社区方案过重，引入成本高于自实现」「现有 crate 不满足 XXX 约束」），不得仅凭「不想引依赖」就自行实现。
- **严禁脚本堆叠式的屎山代码**：大段可复用的逻辑必须抽成函数或模块；同一段代码不得在多处复制粘贴，发现重复即应提取为公共函数。
- **函数与文件长度控制**：不建议超长 `fn` 和超长单文件；但若业务确有必要允许保留——同样反对为了拆分而拆分，导致大量碎片文件和碎片函数。

## 10. 提交前自检

改动涉及模块依赖时，运行以下命令确认无越界（应全部无输出）：

```bash
grep -rn -E "use crate::(agent|gateway|worker|cli)" src/shared/
grep -rn -E "use crate::shared::(config|schema|logger)::" src/shared/config/ src/shared/schema/ src/shared/logger/
grep -rn "use crate::shared::db" src/shared/models/
grep -rn "use crate::shared::models" src/shared/db/
```
