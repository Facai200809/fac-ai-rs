# 步骤 07：验收与自检

> 文件：无代码改动（收口步）
> 依赖：[步骤 01](./01-scope-types-and-resource-composer.md) – [步骤 06](./06-contract-sync.md)

---

## 目标

以显式清单确认 ADR-059 的决策逐条落地，跑通全量自检，并把**未做项与待确认项**移交清楚——不在收口时留下口头约定。

---

## 验证命令

```bash
# 1. 编译（含新增泛型约束在全部调用点的收敛）
cargo check

# 2. 全量单元测试（含新增 src/test/unit/resource_scope.rs）
cargo test --lib

# 3. 真库集成（需 PostgreSQL + Redis；用例 #[ignore]）
cargo test --lib -- integration::conversation_scope_alignment --ignored --nocapture

# 4. 既有集成回归（确认步骤 04 的「无作用域维持现状」未破坏其它资源）
cargo test --lib -- integration:: --ignored --nocapture

# 5. 静态 + 契约一致性自检（依赖方向、契约同步、决策索引）
bash .workbuddy/skills/facai-selfcheck/scripts/selfcheck.sh
```

---

## 验收清单

### 决策落地（对应 ADR-059 决策 1–8）

| # | 决策 | 验收方式 |
|---|---|---|
| 1 | 作用域单点声明、各 View 共用 | `conversation.rs` 中 `AuthScopes` 仅出现一次；四类 View 从同一 `Resource` 派生；`List::scope_tenant` / `scope_user` 已从代码库消失（`grep -rn "scope_tenant\|scope_user" src/` 应无输出） |
| 2 | 可见性等价 + 不可见 404 | 集成用例 #2 / #3 / #4 / #5 / #8 全绿；响应**不是 403** |
| 3 | 不因角色豁免 | 集成用例 #6 / #7 全绿（`tenant_admin` / `super_admin` 均 404） |
| 4 | 逐资源对齐 + 显式声明 | 全部声明式 View 已迁移——`grep -rnE "(List\|Detail\|Update\|Delete\|All)::<" src/gateway/handler/business/` 应无输出（一律经 `Resource` 构造；`Create` 不在其中，见决策 6）；每个资源文件有「无作用域」理由注释 |
| 5 | `Update` / `Delete` 同批闭合 | 集成用例 #3 / #4 的 **DB 副作用断言**全绿（title 未变 / `deleted_at` 仍 NULL） |
| 6 | `Create` 不在范围 | `conversation.rs` 的 create 仍为自定义 `Endpoint`；`Resource` 未提供 `create` |
| 7 | 对外开放以本决策为前置 | 本批不含开放通道（属批二，`todos/README.md`）；ADR-057 的实现计划须引用本决策为前置 |
| 8 | 契约同步 | `spec/auth-contract.md` §5 已改写且不再残留通用性「已知限制」；`spec/api-contract.md` 三方法已补归属校验；selfcheck 无 FAIL |

### 无损性

| # | 项 | 期望 |
|---|---|---|
| 1 | `GET /conversation/list` | 结果集与改造前一致（集成用例 #9 + 既有测试） |
| 2 | 无作用域资源（message / user / group / memory / log / tenant） | 可见范围与改造前一致；`is_empty()` 时不产生额外过滤（既有集成测试全绿） |
| 3 | `/media`、`/upload`、`/chat*` | **零改动**（本批未触碰）；`/media` 的同租户管理员豁免仍生效 |
| 4 | 数据库 / 迁移 | 无 schema 变更、无 migration、无需数据回填 |
| 5 | 依赖方向 | `ARCHITECTURE.md` §3.3 自检命令无输出；selfcheck 无越界 |

---

## 交付前待确认项（本仓无法自行核对）

| # | 项 | 为什么本步无法确认 | 建议动作 |
|---|---|---|---|
| 1 | **前端是否存在「按 ID 打开 / 修改 / 删除他人会话」的入口** | 前端工程不在本仓（仅有 `docs/external/frontend-integration-guide.md`），无法静态 grep 出调用点 | 上线前由前端侧确认；若有，需同步改造（管理侧跨用户查看应走新设计的受控端点，而非放宽本决策，见 ADR-059 负面后果 1 的触发条件） |
| 2 | `/media` 与详情接口的豁免差异是否可接受 | 属产品判断（出现「管理员下载得到产物、打不开会话详情」） | 若认为不可接受，另立对 ADR-028 的独立修订；**不在本批范围内统一** |
| 3 | `message` 资源缺口是否需要一并收紧 | 属「收紧」而非「对齐」，超出 ADR-059 授权 | 按需另立 ADR；本轮仅登记（步骤 04 + 步骤 06 契约条目） |

---

## 未做项移交

| 项 | 去向 |
|---|---|
| ADR-058 + ADR-057（外部身份 + 开放通道）实现计划 | `todos/README.md` 批二条目（待拆） |
| `message` 的租户作用域收紧（含 `message::Create` 不校验 `conversation_id` 归属） | 需新 ADR；已在 `spec/auth-contract.md` 留剩余限制条目 |
| 管理面资源是否引入「按操作者过滤」 | 不在任何既有 ADR 内；如需，另立决策 |
| ADR-057 的开放子集复用本步能力（`/open/v1/conversation/{id}`） | 批二实现时引用本决策为前置，**不重复实现归属校验**（ADR-059 备选方案 A 已放弃） |

---

## 设计要点

1. **验收以「可 grep 的不变量」表达，不只靠测试通过。** 决策 1 的核心是「不存在第二条声明路径」，因此验收里显式要求 `scope_tenant` / `scope_user` 从代码库消失、`List::<` 等直接构造从 `business/` 消失——这类断言比「测试全绿」更能防回归，因为测试只覆盖已写的用例。
2. **写路径的验收必须落到 DB 状态。** 状态码 404 只能证明「请求被拒」，`title` 未变 / `deleted_at` 仍为 NULL 才证明「数据未被改动」；越权写不可逆，这是本批最高价值项。
3. **待确认项集中列出，不夹在设计要点里。** 前端的调用点分布是**本仓不可知**的事实，必须在交付时显式提请对方确认，而不是默认没问题。
4. **`/media` 的差异不在本批统一。** 它是 ADR-028 的既有语义，改动它需要独立修订；本批只保证「与 `List` 一致」这一条不变量。
5. **本批可独立上线。** 无 schema 变更、无新增进程、无对外接口变化；部署仍为单机 `deploy.sh`（gateway + worker 重启），与 `DEPLOYMENT.md` 的当前形态一致——**不需要等开放通道（批二）**，这正是 ADR-059 单列一批的目的。
