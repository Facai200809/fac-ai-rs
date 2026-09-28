---
trigger: model_decision
description: 当需要编写测试代码时必看
---

# FacAI 测试代码规范

> 触发方式 `model_decision`（见 frontmatter）：编写或修改任何测试代码（`#[test]` / `#[cfg(test)]` 模块）时必看，并遵守以下全部指令。
> 与 `coding-rule.md` 配套：后者约束业务代码，本文件约束测试代码。

---

## 1. 测试必须归口到 test 模块（红线）

**禁止随地大小测。**

- 所有测试代码必须放进 `src/test/` 模块树（按 `unit` / `integration` / `e2e` / `tmp` 分类），或被测模块末尾的内联 `#[cfg(test)] mod tests`。
- 业务源码文件中不得保留散落的 `#[test]` 函数；仅当测试与某个模块强绑定时，才允许在该模块末尾内联 `mod tests`。
- **临时排查 / debug 用的测试、`println!` 探针、一次性验证代码，在排查任务完成后必须立即删除**，不得提交入库。确需长期保留的草稿用例，放入 `src/test/tmp/` 并以 `#[ignore]` 标记。

判定口诀：能进 `src/test/` 的不内联；能内联的不散落；都不允许污染业务源码。

## 2. 按功能点拆分测试文件（红线）

**禁止把所有测试堆进 `mod.rs`。**

- `mod.rs` 仅作模块入口，只负责 `pub mod xxx;` 子模块登记与必要的模块级注释，**不放测试函数**。
- 测试用例必须按「功能点 / 被测单元」拆分到独立的 `.rs` 文件：
  - 每个文件聚焦一个功能点，文件名与被测对象对应，如 `config.rs`（配置校验）、`db_reader.rs`（数据库读取）、`snowflake.rs`（ID 生成）。
  - 多个测试共享的 fixture（如构造合法配置的工厂函数）放在同功能点文件内私有；跨功能点复用的 fixture 才上提到 `unit` 目录的共享文件。
- 反对两个极端：既禁止「一个 `mod.rs` 装全部」，也禁止「每个测试一个文件」导致碎片化。颗粒度以功能点为准。

## 3. 测试组织与命名

- 单元测试放 `src/test/unit/`，集成测试放 `src/test/integration/`（或 `tests/` 目录），端到端放 `src/test/e2e/`。
- 新增测试文件必须在对应 `mod.rs` 中 `pub mod xxx;` 登记，未登记的文件不会被编译，也不得被引用。
- 测试函数用中文命名，描述被测行为，如 `合法配置通过校验`、`字符串字段为空时收集错误`。
- 复用已有 fixture / 工厂函数，禁止每个测试重复构造完整结构（遵循 `coding-rule.md` §8 复用与代码组织）。
- 断言走 `assert_eq!` / `assert!`，明确断言点；测试代码内允许 `.unwrap()` / `.expect()`。
- 运行时边界用例（checkpoint 事务回滚、挂起/恢复路径、Hook 决策优先级合并、推理相位注入）**MUST** 按功能点拆入 `src/test/unit/` 对应文件，禁止内联在业务源码散落（对齐 `coding-rule.md` §10）。

## 4. 提交前自检

新增或移动测试文件后，确认：

```bash
# 1. mod.rs 仅作入口，不含 #[test] 函数（应无输出）
grep -rn "#\[test\]" src/test/*/mod.rs

# 2. 无临时 debug 代码残留（应无输出）
grep -rn -E "dbg!|println!\(.*debug|todo!\(" src/test/ src/

# 3. 单元测试通过
cargo test --lib
```
