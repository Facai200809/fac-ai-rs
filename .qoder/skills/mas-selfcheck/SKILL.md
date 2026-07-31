---
name: mas-selfcheck
description: 依据 MAS 项目的 ARCHITECTURE.md 与 coding-rule.md 执行自动化代码自检，覆盖模块依赖方向红线、Feature 门控、错误处理与日志规范、Entity/数据库约定、config.toml 与 config.example.toml 字段同步、cargo 编译验证。当用户要求自检、检查代码合规性、提交前 review、或调用 /mas-selfcheck 时使用。
---

# MAS 代码自检

依据 `ARCHITECTURE.md`（架构边界）和 `.qoder/rules/coding-rule.md`（编码规则），对 `src/` 执行自动化 + 人工 review。

## 快速开始

**第一步：运行自检脚本**

```bash
bash .qoder/skills/mas-selfcheck/scripts/selfcheck.sh
```

可选参数：
- `--fast`：跳过 cargo 编译，仅做静态检查（秒级完成）
- `--clippy`：额外运行 `cargo clippy`（较慢）

脚本退出码：`0` = 通过（可能含 WARN），`1` = 有 FAIL 必须修复。

**第二步：解读输出**

| 级别 | 含义 | 处理方式 |
|------|------|----------|
| `[PASS]` | 检查通过 | 无需处理 |
| `[WARN]` | 存在风险，需人工确认 | 判断是否为误报或可接受（如占位代码） |
| `[FAIL]` | 违反红线规则 | **必须修复后才能提交** |

**第三步：执行下方人工 Review Checklist**

脚本只能覆盖可静态分析的规则；注释命名、复用组织等需人工 review。

## 脚本检查项（自动化）

| 分组 | 检查内容 | 对应规则 |
|------|----------|----------|
| §1 依赖方向 | shared 反向依赖上层、叶子模块互依、models↔db 循环、agent 反向依赖 | 红线，FAIL |
| §2 import | 跨模块多级相对路径 `super::super::` | WARN |
| §4 错误处理 | 非测试代码 `.unwrap()`/`.expect()`、业务模块 `println!`（排除 eprintln!） | WARN |
| §5 Entity | models 绕过 base 宏直接引 prelude、业务代码直接用 chrono 生成时间戳（base.rs 实现除外） | WARN |
| §7 配置 | config.toml 与 config.example.toml 字段集合差异 | WARN |
| §3 编译 | `cargo check`（默认 agent）+ `cargo check --features gateway,worker`；可选 clippy | FAIL |

> 注：§1 依赖方向是红线，任何 FAIL 都不得跳过。Feature 门控（§3 规则）通过两次不同 feature 组合的 cargo check 间接验证——若纯 agent 编译失败而全 feature 通过，说明有未门控的可选依赖引用。

## 人工 Review Checklist

逐条确认（脚本无法可靠自动化）：

- [ ] **§2 import**：跨模块引用用绝对路径 `crate::shared::...`，内部才用 `super::`
- [ ] **§2 可见性**：新增子模块已在对应 `mod.rs` 中 `pub mod xxx;` 登记；内部实现未滥用 `pub`
- [ ] **§5 Entity**：新建表用了 `entity_base!`/`entity_base_with_tenant!` 宏；固定四字段（id/created_at/updated_at/deleted_at）齐全
- [ ] **§5 查询**：查询走 `reader::one/all/list`，增删改走 `operator::*`，未在 Entity 内写查询逻辑
- [ ] **§6 DTO**：请求响应体放 `schema/`，DB Entity 放 `models/`，两者未混放
- [ ] **§8 注释**：公开函数有 `///` 文档注释；模块有 `//!` 职责说明；注释为中文
- [ ] **§9 复用（语义级重复检测）**：脚本无法检测重复代码，由 Agent 用语义能力判断：
  - **改名复制粘贴**：扫描 `src/` 内同层级函数，判断是否有「仅变量名/类型名不同，控制流和结构完全一致」的代码段（如把 `user_id` 改成 `chat_id` 就整段搬走的查询逻辑）。发现即标记，提示提取公共函数。
  - **结构性重复**：多个函数是否走了「几乎相同的编排步骤」（如连接 → 查询 → 映射 → 返回），仅中间细节不同。发现则提示抽象为泛型或 trait。
  - **判断标准**：8 行以上、仅表面差异（变量名、类型参数、字符串字面量）而核心逻辑相同的代码段视为重复；`use`/`#[derive]`/闭括号等模板代码不算。
  - **社区调研**：新增的复杂功能，是否已先调研 crates.io 有无成熟 crate，而非直接手写。
  - 检查范围：`agent/`、`gateway/`、`worker/`、`shared/` 中非测试代码。

## 修复指引

**§1 FAIL（依赖方向越界）**：这是架构红线。检查 `use crate::` 路径——共享层不能引用应用层，叶子模块不能互引，models 与 db 不能互引。修正方向或经接口/trait 解耦。

**§7 WARN（配置不同步）**：新增配置字段时必须三处同步——`config.toml`（默认值）、`config.example.toml`（示例）、`loader.rs`（结构体字段 + `validate` 校验）。脚本会列出哪边多了/少了哪些字段。

**§4 WARN（println/unwrap）**：`println!` 在业务模块中应替换为 `tracing` 宏；`unwrap()/expect()` 应改用 `?` 传播错误。占位代码（`mod.rs` 的 "待实现" 输出）可暂留，实现时替换。

## 结果汇报格式

自检完成后，向用户汇报应包含：

```
自检完成：PASS: N | WARN: N | FAIL: N
[如有 FAIL] 必须修复的项：...
[如有 WARN] 需确认的项：...
```
