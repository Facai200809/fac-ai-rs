---
name: facai-selfcheck
description: 依据 FacAI 项目的 ARCHITECTURE.md、coding-rule.md、test-rule.md 与 spec/（行为契约）执行自动化代码自检，覆盖模块依赖方向红线、错误处理与日志规范、Entity/数据库约定、测试代码归口规范、测试覆盖度检查、行为契约同步检查（确定性缺失自动修补）、cargo 编译验证。发现问题自动订正并迭代校验直到全部通过，随后交付汇报（不自动提交推送）。当用户要求自检、检查代码合规性、提交前 review、或调用 /facai-selfcheck 时使用。
---

# FacAI 代码自检

依据 [ARCHITECTURE.md](../../../ARCHITECTURE.md)（架构边界）、[coding-rule.md](../../rules/coding-rule.md)（编码规则）、[test-rule.md](../../rules/test-rule.md)（测试规范）和 [spec/](../../../spec/README.md)（行为契约），对**新代码**执行自动化 + 人工 review。

## 检查范围

**默认：增量模式**——只检查未合并到 `origin/main` 的新代码。

新代码包括：
- 当前分支已提交但未合并到 `origin/main` 的改动
- 本地 `main` 分支有但未推送到 `origin/main` 的提交
- 工作区中已暂存但未提交的改动
- 工作区中未暂存的改动
- 未追踪的新文件（`git ls-files --others`）

基准点：`origin/main`。脚本通过 `git diff origin/main` + `git ls-files --others` 确定变更文件集，只对这些文件运行静态检查。

**`--all` 模式**：强制全量扫描 `src/` 下所有 `.rs` 文件（用于全量回归或首次接入）。

**始终全量的检查**：`cargo check` 不受增量模式影响——编译是全项目级的。

## 治理流程（检验 → 订正 → 校验 → 汇报）

本技能遵循**闭环治理**原则：发现问题必须自动订正，订正后重新校验，循环迭代直到全部通过。**不可中途停止、不可跳过校验。**

```
检验（运行 selfcheck.sh）
  ├─ FAIL = 0 且 WARN 全部确认/修复 → 全部通过 → 交付汇报
  └─ 有 FAIL 或待修 WARN → 自动订正 → 重新检验（回到起点）
```

1. **检验**：运行自检脚本，收集全部 FAIL / WARN
2. **订正**：对每个 FAIL 立即修复；对每个 WARN 判断是否为误报或可接受——需修复的立即订正，确认为误报/占位的在汇报中说明理由
3. **校验**：修复后重新运行自检脚本，确认问题已消除
4. **循环**：若仍有未通过项，重复步骤 2-3，直到 **FAIL = 0 且无待处理 WARN**
5. **交付汇报**：全部通过后，向用户汇报自检结论（PASS / WARN / FAIL 汇总、订正内容、遗留待确认项）。**不执行 `git add` / `git commit` / `git push`**——提交与推送属对外动作，由用户另行决定或指示（与 `facai-coding` 第八步一致）

> 红线：未经最终校验通过的代码不得交付。每次订正后必须重新运行脚本确认，不可凭主观判断跳过校验。

## 快速开始

**第一步：运行自检脚本**

```bash
bash .workbuddy/skills/facai-selfcheck/scripts/selfcheck.sh
```

可选参数：
- `--fast`：跳过 cargo 编译，仅做静态检查（秒级完成）
- `--clippy`：额外运行 `cargo clippy`（较慢）
- `--all`：强制全量检查（忽略增量，扫描所有 `.rs` 文件）

脚本退出码：`0` = 通过（可能含 WARN），`1` = 有 FAIL 必须修复。

**第二步：解读输出**

| 级别 | 含义 | 处理方式 |
|------|------|----------|
| `[PASS]` | 检查通过 | 无需处理 |
| `[PASS]（无新代码）` | 该目录下没有变更文件 | 跳过 |
| `[WARN]` | 存在风险，需人工确认 | 判断是否为误报或可接受 |
| `[FAIL]` | 违反红线规则 | **必须修复后才能提交** |

**第三步：执行下方人工 Review Checklist**

脚本只能覆盖可静态分析的规则；注释命名、复用组织等需人工 review。

## 脚本检查项（自动化）

| 分组 | 检查内容 | 范围 | 级别 |
|------|----------|------|------|
| §1 依赖方向 | shared 反向依赖上层、叶子模块互依、models↔db 循环、agent 反向依赖 | 增量 | FAIL |
| §2 import | 跨模块多级相对路径 `super::super::` | 增量 | WARN |
| §3 错误处理 | 非测试代码 `.unwrap()`/`.expect()`、业务模块 `println!`（排除 eprintln!） | 增量 | WARN |
| §4 Entity | models 绕过 base 宏直接引 prelude、业务代码直接用 chrono 生成时间戳（base.rs 除外） | 增量 | WARN |
| §测试代码 | `src/test/` 外的业务源码散落测试函数（`#[test]`/`#[tokio::test]`/`#[xxx::test]` 等） | 增量 | FAIL |
| §测试覆盖度 | 含可测逻辑（`pub fn`）的业务模块缺少测试覆盖（无内联测试也无外部测试引用） | 增量 | WARN |
| §10 Agent 运行时边界 | 运行时主路径散落 DB 写入口、`suspend` 语义与决策表绕过、Hook 决策优先级 | 增量 | FAIL / WARN |
| §行为契约同步 | 涉及行为契约的源码（models/db/schema/handler/middleware/auth/migration）有变更但对应 spec/*.md 未同步；确定性缺失（新增表名/迁移名未登记）自动修补进 spec 清单 | 增量 | WARN / 自动修补 |
| §9 编译 | `cargo check`；可选 clippy | 全量 | FAIL |

> 注：§1 依赖方向是红线，任何 FAIL 都不得跳过。

## 人工 Review Checklist

逐条确认（脚本无法可靠自动化），检查范围为本次新增/修改的代码：

- [ ] **§2 import**：跨模块引用用绝对路径 `crate::shared::...`，内部才用 `super::`
- [ ] **§2 可见性**：新增子模块已在对应 `mod.rs` 中 `pub mod xxx;` 登记；内部实现未滥用 `pub`
- [ ] **§4 Entity**：新建表用了 `entity_base!`/`entity_base_with_tenant!` 宏；固定四字段（id/created_at/updated_at/deleted_at）齐全
- [ ] **§4 查询**：查询走 `reader::one/all/list`，增删改走 `operator::*`，未在 Entity 内写查询逻辑
- [ ] **§5 DTO**：请求响应体放 `schema/`，DB Entity 放 `models/`，两者未混放
- [ ] **§7 注释**：公开函数有 `///` 文档注释；模块有 `//!` 职责说明；注释为中文
- [ ] **§8 复用（语义级重复检测）**：脚本无法检测重复代码，由 Agent 用语义能力判断：
  - **改名复制粘贴**：判断是否有「仅变量名/类型名不同，控制流和结构完全一致」的代码段。发现即标记，提示提取公共函数。
  - **结构性重复**：多个函数是否走了「几乎相同的编排步骤」（如连接 → 查询 → 映射 → 返回），仅中间细节不同。发现则提示抽象为泛型或 trait。
  - **判断标准**：8 行以上、仅表面差异（变量名、类型参数、字符串字面量）而核心逻辑相同的代码段视为重复；`use`/`#[derive]`/闭括号等模板代码不算。
  - **社区调研**：新增的复杂功能，是否已先调研 crates.io 有无成熟 crate，而非直接手写。

## 修复指引

**§1 FAIL（依赖方向越界）**：架构红线。检查 `use crate::` 路径——共享层不能引用应用层，叶子模块不能互引，models 与 db 不能互引。修正方向或经接口/trait 解耦。

**§3 WARN（println/unwrap）**：`println!` 在业务模块中应替换为 `tracing` 宏；`unwrap()/expect()` 应改用 `?` 传播错误。占位代码可暂留，实现时替换。

**§测试代码 FAIL（业务源码散落测试）**：测试代码只能放 `src/test/` 模块树（见 `test-rule.md` §1）。将散落在业务文件中的 `#[test]` 函数 / `#[cfg(test)] mod tests` 移入 `src/test/unit/` 下按功能点命名的独立文件。

**§测试覆盖度 WARN（缺少测试覆盖）**：该文件含 `pub fn` 可测逻辑，但既无内联 `#[cfg(test)] mod tests`，也无 `src/test/` 下测试文件引用。建议按功能点在 `src/test/unit/` 新增测试文件。纯转发 / 占位 / 需活体资源的集成逻辑可通过注释标记忽略（见下方）。

**§行为契约同步 WARN / 自动修补（spec 未同步）**：
- **自动修补**：脚本对确定性缺失（新增表名 / 迁移名未登记到 spec 清单）自动补入对应 spec（幂等追加，修补行标注「（自动修补）」），输出 PASS 并提示人工补充占位描述。
- **WARN 场景**：行为变化需语义判断（字段 / 端点 / 认证逻辑等描述性变更），脚本无法自动修补，处理方式：
1. 查看本次 git diff，识别哪些行为发生了变化（新增字段、新增端点、修改认证逻辑等）
2. 对照下表定位需要更新的 spec 文件：
   - `shared/models/`、`shared/db/` → `spec/database-contract.md`（表结构、查询层契约）
   - `shared/schema/`、`gateway/handler/`、`gateway/router.rs`、`gateway/error.rs` → `spec/api-contract.md`（DTO、端点、错误码）
   - `gateway/middleware/`、`shared/auth/` → `spec/auth-contract.md`（认证流程、密码安全）
   - `src/migration/` → `spec/migration-contract.md`（迁移清单、新增迁移流程）
3. 按 `/facai-contract` 方法论处理：最新决策（ADR 已 Accepted / 用户明确指示）→ 直接更新；临时想法 / 不确定 → 询问用户后更新
4. 更新 spec 后重新运行自检，确认 WARN 消除（spec 文件变更后脚本自动识别为已同步）

## 文件级忽略标记

在源码文件中添加注释标记，可让脚本跳过该文件的特定 WARN 检查：

| 标记 | 跳过的检查 | 适用场景 |
|------|----------|----------|
| `// selfcheck:ignore-coverage` | 测试覆盖度 WARN | 声明式框架生成的 CRUD 转发层、路由注册、纯配置代码等不适合单测的文件 |
| `// selfcheck:ignore-contract` | 行为契约同步 WARN | 文件变更不涉及行为变化（如纯路径重构、格式调整），且目录下所有变更文件都标记了才生效 |

标记放在文件头部（模块注释之后、`use` 之前），一行即可：

```rust
//! 某某 handler：资源描述。

// selfcheck:ignore-coverage

use crate::...;
```

> 注意：`ignore-contract` 是按目录前缀批量检测的——只有该前缀下**所有**变更文件都标记了才跳过。部分文件标记不会生效。

---

## 结果汇报格式

自检完成后，向用户汇报应包含：

```
自检完成：PASS: N | WARN: N | FAIL: N
检查范围：增量（N 个文件） / 全量
[如有 FAIL] 必须修复的项：...
[如有 WARN] 需确认的项：...
```
