# 步骤 01：外部身份 schema（`sys_users.kind` + `ext_user_identities`）

> 文件：`src/shared/schema/system.rs`、`src/shared/models/system.rs`、`src/migration/m20260928_000001_external_user_identities.rs`、`src/migration/mod.rs`
> 依赖：无（阶段 1 起点）

---

## 目标

把「外部身份 = `sys_users` 中的影子行」这一模型落到 schema：给 `sys_users` 增 `kind` 区分列，新建 `ext_user_identities` 承载「外部标识 → 内部影子身份」的可查索引（ADR-058 决策 1 / 2 / 4）。

---

## 模块结构

```
src/shared/
├── schema/system.rs        ← UserKind 枚举（+ User DTO 增 kind 字段）
└── models/system.rs        ← user entity +kind 列；新增 ext_user_identity entity

src/migration/
├── m20260928_000001_external_user_identities.rs   ← 新增（ALTER + CREATE TABLE + 索引）
└── mod.rs                                           ← 注册新迁移

src/test/unit/
├── migration.rs            ← 既有：迁移一致性检查（新增表/列需纳入）
└── user_kind.rs            ← 新增：UserKind 枚举 DB 字符串往返
```

---

## 核心定义

### 1. `UserKind` 枚举（`src/shared/schema/system.rs`）

与既有 `UserRole` 完全同构（`snake_case` DB 字符串、`from_db_str` 未知值兜底、`to_db_str` 反查、`Display`）：

```rust
/// 身份来源枚举（ADR-058 决策 2 / 3）。
///
/// 与 [`UserRole`] **正交**：`kind` 回答「这个身份由谁签发」，`role` 回答「权限多大」。
/// 外部身份恒为 `kind = External` + `role = User`，两条约束各自独立生效——
/// `kind` 管登录禁用与管理端可见性，`role` 管管理面路径拦截。
///
/// 数据库中以 `snake_case` 字符串存储（`platform` / `external`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum UserKind {
    /// 平台用户：由 FacAI 自己签发（管理面创建 / 注册）
    Platform,
    /// 外部身份：由外部平台声明，FacAI 建影子行承载（ADR-058 决策 1）
    External,
}

impl UserKind {
    /// 从数据库字符串解析，未知值回退为平台用户（存量行语义）。
    pub fn from_db_str(s: &str) -> Self { ... }

    /// 转为数据库存储字符串。
    pub fn to_db_str(self) -> &'static str { ... }
}

impl std::fmt::Display for UserKind { ... }
```

- 未知值回退 `Platform`：与 `UserRole::from_db_str` 的「未知回退 `User`」策略一致——**默认更严**（外部身份是少数派，兜底成平台用户不会意外放大权限）。

### 2. `User` DTO 增字段（`src/shared/schema/system.rs`）

```rust
pub struct User {
    pub id: SnowflakeId,
    pub tenant_id: SnowflakeId,
    pub username: String,
    pub role: UserRole,
    /// 身份来源（ADR-058 决策 2）。前端可据此隐藏外部影子身份的管理操作入口。
    pub kind: UserKind,
    pub email: Option<String>,
    // ... 其余字段不变
}
```

`From<Model>` 映射里补 `kind: UserKind::from_db_str(&m.kind)`（该 DTO 用手写 `From`，非 `model_dto!`，见现文件 110–126 行）。

### 3. `user` entity 增列（`src/shared/models/system.rs`）

```rust
entity_base_with_tenant!("sys_users", {
    #[sea_orm(unique)]
    username: String,
    password_hash: String,
    role: String,
    /// 身份来源：`platform` | `external`（ADR-058 决策 2，DB 默认 `platform`）
    kind: String,
    email: Option<String>,
    // ... 其余字段不变
});
```

### 4. `ext_user_identity` entity（`src/shared/models/system.rs` 新增子模块）

```rust
pub mod ext_user_identity {
    // 外部身份映射表（ADR-058 决策 4）：外部标识 → 内部影子身份的可查索引
    use crate::shared::models::base::entity_base_with_tenant;

    entity_base_with_tenant!("ext_user_identities", {
        /// 外部应用标识（由 FacAI 生成、随 key 下发，ADR-057 决策 16）
        app_id: String,
        /// 外部平台声明的用户标识（原样存储，规范化在写入前完成）
        external_user_id: String,
        /// 指向 sys_users.id 的影子行
        user_id: i64,
        /// 展示名（可空）
        display_name: Option<String>,
    });

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
}
```

### 5. 迁移 `m20260928_000001_external_user_identities.rs`

`up()` 三步（对齐 `m20260928_000002` 与本计划步骤 05 的迁移，同日两序号）：

```rust
async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
    // 1) sys_users 增 kind 列（NOT NULL DEFAULT 'platform'，存量行自动归类，无数据回填，ADR-058 决策 2）
    manager.alter_table(add_kind_column()).await?;

    // 2) ext_user_identities 建表（entity_base_with_tenant! 四固定字段 + 业务字段）
    manager.create_table(create_ext_user_identities()).await?;

    // 3) 索引
    //    - idx_ext_user_identities_user_id（普通，user_id 反查）
    //    - uk_ext_user_identities_app_external（部分唯一，(tenant_id, app_id, external_user_id) WHERE deleted_at IS NULL）
    //    - idx_ext_user_identities_tenant_id（普通，tenant 维度列表/清理）
    Ok(())
}

async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
    // 反序：drop 索引随表删除 → drop 表 → drop 列
}
```

列定义（对齐 `m20260915_000001` 的写法）：

| 列 | 类型 | 说明 |
|---|---|---|
| `id` | `BIGINT NOT NULL PRIMARY KEY` | 雪花 ID |
| `tenant_id` | `BIGINT NOT NULL` | 归属租户 |
| `app_id` | `VARCHAR(64) NOT NULL` | 外部应用标识 |
| `external_user_id` | `VARCHAR(256) NOT NULL` | 外部平台声明的用户标识 |
| `user_id` | `BIGINT NOT NULL` | 影子行 `sys_users.id` |
| `display_name` | `VARCHAR(256) NULL` | 展示名 |
| `created_at` / `updated_at` | `BIGINT NOT NULL` | 毫秒时间戳 |
| `deleted_at` | `BIGINT NULL` | 软删标记 |

`sys_users.kind` 列定义：`VARCHAR(16) NOT NULL DEFAULT 'platform'`。

---

## 调用关系

```
                ┌────────────────────────────────────────┐
                │ sys_users                              │
                │  id │ tenant_id │ username │ kind │ ... │
                └───────────────┬────────────────────────┘
                                │ user_id（无外键，自建普通索引，ADR-058 现状约束 4）
                                ▼
                ┌────────────────────────────────────────┐
                │ ext_user_identities                    │
                │  id │ tenant_id │ app_id │             │
                │  external_user_id │ user_id │ ...      │
                └────────────────────────────────────────┘
                 唯一键 (tenant_id, app_id, external_user_id)

  读侧（步骤 02 实现）：
  外部标识 (tenant, app, ext_id) ──查 ext_user_identities──▶ 影子 user_id ──▶ AuthUser
```

---

## 设计要点

1. **`kind` 独立成列而非复用 `role`**（ADR-058 决策 3）：身份来源与权限等级会各自演进（外部身份将来可能需要受限的某种角色），绑死会在下一步被迫再拆。
2. **`NOT NULL DEFAULT 'platform'` 让 schema 变更无数据迁移**（ADR-058 理由 4）：存量行自动归类为平台用户，上线零回填、零停服。
3. **唯一键做成「部分唯一索引」而非表级唯一约束**：项目全部既有部分唯一索引（`uk_agent_skills_tenant_name` 等）都是 `WHERE deleted_at IS NULL`（`database-contract.md` §6）。跟随惯例的一致收益大于「映射行不会软删」的推测——若将来需要「解绑后重新开户」，软删 + 重建是唯一可用路径。
4. **`external_user_id` 用 `VARCHAR(256)` 而非 `TEXT`**：它是**唯一键的组成部分**，PostgreSQL 的 B-tree 索引对超长键有限制（b-tree index row size 上限 ~1/3 page）。256 字符给足余量同时保住索引可用。
5. **不建外键**：全库无外键约束是既有现状（`database-contract.md` §6），`user_id` 只用普通索引。唯一例外是 `llm_models.provider_id`（ADR-033 决策 7 的特批），本表不在例外内。
6. **`User` DTO 暴露 `kind`**：管理端列表要按 `kind` 过滤（步骤 02），前端也需据此隐藏外部影子身份的密码/角色操作入口——不暴露则前端只能靠 `username` 前缀猜。
7. **软删语义**：本表软删仅作「解绑」用途，本期不产生软删行（开户只增不删）；`deleted_at IS NULL` 过滤在步骤 02 的查询里强制。

---

## 验收

```bash
cargo run -- migration                # 幂等执行成功
cargo test --lib migration            # 迁移一致性检查通过
cargo test --lib user_kind            # UserKind 往返 …（步骤 02 补）
```

- [ ] `sys_users.kind` 列存在，存量行值均为 `platform`
- [ ] `ext_user_identities` 表与 3 条索引存在
- [ ] `cargo run -- migration` 重复执行 no-op
- [ ] `down()` 可逆（人工核对反序操作完整）
- [ ] entity 定义与迁移列一一对应（`migration-contract.md` §6 一致性要求）
