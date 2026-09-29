# 59 资源作用域对齐（详情 / 更新 / 删除与列表一致）

> 依据：ADR-059（`decisions/059-resource-scope-alignment.md`）
> 覆盖：ADR-059 全部决策（1–8）——作用域单点声明、可见性等价、不因角色豁免、逐资源对齐（`conversation` 为必改项）、`Update` / `Delete` 同批闭合、`Create` 不在范围、对外开放以本决策为前置、契约同步。
> 不包含：ADR-057 开放通道与 ADR-058 外部身份（属批二，见 `todos/README.md`）；`message` 与各管理面资源的归属**收紧**（ADR-059 决策 4 明确维持现状，仅登记遗留项，见步骤 04）。

> ⚠️ **前置条件（红线）**：本计划依据已 Accepted 的 ADR-059，且已在 `decisions/README.md` 索引登记（`coding-rule.md` §11）。未建档的决策不得进入计划或编码阶段。

---

## 目标

把「同一资源的可见范围」从「只有 `List` 有作用域」改为「**同一资源的作用域单点声明、`List` / `Detail` / `Update` / `Delete` 共用**」，使**列表不可见的资源，详情 / 更新 / 删除一律不可见（返回 404）**，闭合 `GET` / `PATCH` / `DELETE /conversation/{id}` 的越权读与越权写。

**验证命令**：

```bash
cargo check
cargo test --lib

# 活体集成（需 PostgreSQL + Redis，用例默认 #[ignore]）
cargo test --lib -- integration::conversation_scope_alignment --ignored --nocapture

# 静态 + 契约一致性自检
bash .workbuddy/skills/facai-selfcheck/scripts/selfcheck.sh
```

**验收不变量**（可陈述、可测试，ADR-059 正面后果）：

> 同一资源、同一身份：`List` 可见 ⇒ `Detail` / `Update` / `Delete` 按 ID 可访问；`List` 不可见 ⇒ 一律 `404`，且**不以 403 区分「不存在」与「无权」**。

## 架构总览

```
src/gateway/handler/
├── view.rs                                      ← 本计划核心（框架层）
│   ├── AuthScope            （提升为 pub）      ← 取值来源：tenant_id / user_id
│   ├── AuthScopes           （新增）            ← 作用域声明值类型 + 唯一折算点 to_filters
│   ├── Resource             （新增）            ← 资源级组合器：四类 View 共用同一份作用域
│   ├── List                 （改造）            ← 构造即声明作用域；移除 scope_tenant/scope_user
│   ├── All                  （改造）            ← 消费作用域，取代硬编码 tenant_id
│   ├── Detail               （改造）            ← 消费作用域（原：只过滤 deleted_at）
│   ├── Update               （改造）            ← 同上
│   └── Delete               （改造）            ← 同上
└── business/
    ├── conversation.rs      （改造，必改项）    ← 声明 tenant + user，四类 View 共用
    ├── message.rs           （改造）            ← 显式声明「无作用域」+ 遗留风险注释
    ├── user.rs              （改造）            ← 显式声明「无作用域」（管理面跨用户视图）
    ├── group.rs             （改造）            ← 同上
    ├── memory.rs            （改造）            ← 同上（cold / warm / hot 三个命名空间）
    ├── log.rs               （改造）            ← 同上（access-log / agent-log）
    └── tenant.rs            （改造）            ← 同上（超管跨租户视图）

src/test/
├── unit/resource_scope.rs                      ← 新增：作用域折算纯逻辑
└── integration/conversation_scope_alignment.rs ← 新增：越权 404 / 管理员不豁免 / 回归

spec/
├── auth-contract.md                            ← §5 数据读取：已知限制条目改写
└── api-contract.md                             ← /conversation/{id} 三方法归属校验描述
```

## 步骤索引

| 步骤 | 文件 | 内容摘要 | 依赖 |
|------|------|---------|------|
| 01 | `01-scope-types-and-resource-composer.md` | `AuthScopes` 值类型 + `Resource` 组合器；`List` 改造；`All` 改造 | 无 |
| 02 | `02-detail-update-delete-scope.md` | `Detail` / `Update` / `Delete` 消费作用域，404 语义 | 01 |
| 03 | `03-conversation-alignment.md` | `conversation` 四类 View 共用同一份作用域（必改项） | 01、02 |
| 04 | `04-other-resources-declaration.md` | 其余资源显式声明「无作用域」+ 遗留风险登记 | 01、02 |
| 05 | `05-tests.md` | 单元（折算）+ 集成（越权 404 / 管理员不豁免 / 回归） | 02、03 |
| 06 | `06-contract-sync.md` | 同步 `spec/auth-contract.md` §5 与 `spec/api-contract.md` | 03、04、05 |
| 07 | `07-acceptance-selfcheck.md` | 全量验收清单 + selfcheck + 未做项移交 | 01–06 |

## 依赖关系图

```
01 ──▶ 02 ─┬─▶ 03 ─┐
           │       ├─▶ 05 ─▶ 06 ─▶ 07
           └─▶ 04 ─┘
```

- `03` 与 `04` 无相互依赖（**可并行**）：两者都只依赖 01 + 02，各自动各自的资源文件。
- `05` 依赖 02（被测能力）+ 03（主用例对象）；`04` 的改动语义等价，无专属测试。
- `06` 必须等 03、04 落地后再改契约——契约不能声称尚未实现的行为。
- `07` 是收口步：全量验收 + selfcheck + 未做项移交。

## 约定

- **依赖方向**：本计划不新增模块、不新增跨层依赖。改动全部落在 `gateway/`（应用层）与 `spec/`；`AuthScopes` 依赖的 `FilterItem` / `FilterValue` 来自 `shared/schema`（叶子），`FilterBuilder` 来自 `shared/db`——均为「应用层 → 共享层」合法方向。
- **import**：跨模块一律绝对路径（`use crate::gateway::handler::view::{AuthScopes, Resource};`）；本计划不新增子模块，`handler/mod.rs` 需补 `AuthScopes` / `Resource` / `AuthScope` 的 re-export。
- **错误处理**：handler 返回 `Result<Res, ApiError>`，`anyhow::Error` 经 `From` 自动转换（`apply_filters` 的返回即此路径）。禁止 `unwrap()` / `expect()`。
- **注释**：中文，公开项必须有 `///` 文档注释；本次新增类型必须写明「为什么这样定」（见各步设计要点）。
- **不复用即违规**：`to_filters` 是全项目唯一的「作用域声明 → SQL 条件」转换点，禁止在 `business/` 内自行拼 `FilterItem`。
- **测试归口**：单元测试 `src/test/unit/`，真库集成 `src/test/integration/`，均在对应 `mod.rs` 登记。
- **行为契约**：改动落在 `gateway/handler/`，按 `coding-rule.md` §12.1 为**必须检查**场景，检查结论与更新动作见步骤 06。

## 关键设计决策（各步骤展开）

1. **作用域是「构造参数」而非「可选配置」**：`List` / `Detail` / `Update` / `Delete` 一律**无默认构造**（原 `new()` 移除），必须显式传入 `AuthScopes`。于是「无作用域」只能写成 `AuthScopes::none()`——**决策 4 要求的「显式声明意图，而不是遗漏」由编译期保证**。
2. **`Resource` 组合器保证「共用同一份」**：同一资源的四类 View 只能从同一个 `Resource` 值派生（`with_scopes` 为模块内私有，外部绕不过）。这使 ADR-059 理由 2 的「把『记得对齐』变成『无法不对齐』」在类型层成立。
3. **不因角色豁免是「不写代码」**：三处改造**不读 `auth.role`**、不设任何 admin 分支——与 `List` 现状一致（其 scope 无条件强制）。`/media` 的同租户管理员豁免（ADR-028）**不动**，差异显式保留。
4. **未命中即 404，不新增错误分支**：越权与不存在共用同一 `ApiError::NotFound` 分支，避免出现 403 → 不泄露资源存在性（决策 2）。
5. **无作用域资源零回归**：`is_empty()` 时**完全跳过** `apply_filters`，SQL 与改造前逐字一致。
6. **本计划不拆文件**：`AuthScopes` / `Resource` 与 `List` / `Detail` 同处 `view.rs`，声明与消费相邻便于 review；`coding-rule.md` §8 明确「反对为了拆分而拆分」。
