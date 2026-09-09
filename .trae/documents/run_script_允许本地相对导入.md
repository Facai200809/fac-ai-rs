# run_script 放开「本地相对导入」限制

## Context

pttx 技能依赖 `run_script` 在 Deno 沙箱里编译 `slides/*.ts`→`.pptx`，其工作流要求把页面拆成多个 `.ts` 文件并相互 `import`（如 `import { createSlide } from './slide-01.ts'`）。

但 `run_script` 的静态校验器 [validator.rs](file:///Users/worker/Workspace/rust/fac-ai-rs/src/agent/tool/builtin/script/validator.rs#L94-L99) 会把脚本里每个 `import` 的模块名交给 [allowlist.rs](file:///Users/worker/Workspace/rust/fac-ai-rs/src/agent/tool/builtin/script/allowlist.rs#L27-L42) 的 `DependencyAllowlist` 前缀判定。白名单只含 `jsr:@std/`、`npm:*`、`node:*` 等**外部依赖前缀**，没有任何本地相对路径。于是：

```ts
import { createSlide } from './slide-01.ts';  // → 未授权的依赖：./slide-01.ts，被拦截
```

这迫使技能走「合并所有页面代码为一个 build.ts / 单文件」的变通写法。

关键判断：**运行时 Deno 本就能读 workspace 内文件**（[runner.rs](file:///Users/worker/Workspace/rust/fac-ai-rs/src/agent/tool/builtin/script/runner.rs#L114-L126)：CWD=workspace、`--allow-read/write={workspace}`、`--no-prompt`）；同时校验器第 3 步 `is_within_workspace`（[validator.rs](file:///Users/worker/Workspace/rust/fac-ai-rs/src/agent/tool/builtin/script/validator.rs#L155-L177)）已把 workspace 外路径（`../` 穿越、绝对路径）拦掉。所以**放开 `./` 本地相对导入是安全的**——静态层它无法逃出 workspace，运行时沙箱也锁死读写范围。纯粹是第 2 步白名单误伤。

## 目标

允许 `run_script` 脚本内以 `./` 开头实现 workspace 本地文件相互 import；外部依赖（`npm:`/`node:`/`jsr:`/其他）仍走原白名单。此改动全局生效，独立于技能 allowed-tools 机制。

（注意：要让 pptx 端到端跑通，还需配套放开「技能激活期间 write_file/edit_file」——那是独立的 allowed-tools 议题，不在本计划内，但两者互补。）

## 改动

### 1. `src/agent/tool/builtin/script/allowlist.rs`（核心）

在 `DependencyAllowlist::new()` 的 `allowed` 集合里增加本地相对导入前缀：

```rust
// 本地 workspace 相对导入（以 ./ 开头，路径边界由 ScriptValidator 第 3 步保证）
"./".to_string(),
```

`is_allowed` 做前缀匹配（`starts_with`），`./slide-01.ts` → 命中。同步更新模块顶部 `//!` 文档，说明「以 `./` 开头的本地相对导入属于 workspace 内文件，由静态校验器路径检查兜底，予以放行」。

安全性：
- 仅 `./` 前缀被放行；`../` 开头、`/xxx` 开头、npm/js url 等都不以 `./` 开头，仍被拒。
- 即便真写了 `./../../etc`，它含 `.` + 但以 `./` 开头会过 allowlist，然而 **validator 第 3 步**对 `../../` 里含 `..` 会以「越权路径」拦截，两层交叉兜底。

### 2. `src/agent/tool/builtin/script/mod.rs`（工具描述）

在 `ScriptTool::description()`（[mod.rs:62-72](file:///Users/worker/Workspace/rust/fac-ai-rs/src/agent/tool/builtin/script/mod.rs#L62-L72)）补充一句：`import ./本地文件` 也允许（workspace 内相互引用），无需合并为单文件。让模型在技能/脚本场景知道可以拆文件。

### 3. `src/test/unit/script_runtime.rs`（测试）

在 `DependencyAllowlist` 与 `ScriptValidator` 两个区块各加用例：

- allowlist：`is_allowed("./slide-01.ts") == true`；`is_allowed("../escape.ts") == false`；`is_allowed("npm:express")` 保持 false（既有用例已覆盖）。
- validator：含 `.ts` 本地相对 import 的脚本 `validate(...)` 返回 `Ok`（走 `./` 放行 + 第 3 步路径检查）。
- 校验器「未授权依赖」用例保持不变，确认 `npm:express` 类外部依赖仍被拦。

### 4. `spec/agent-contract.md`（契约同步，facai-contract 口径）

更新 [agent-contract.md:687](file:///Users/worker/Workspace/rust/fac-ai-rs/spec/agent-contract.md#L687) 的「依赖白名单 | `DependencyAllowlist`」行，补充：以 `./` 开头的 workspace 本地相对导入放行，外部依赖仍限白名单前缀。运行时语句（第 695/704 行）不改——workspace 隔离语义未变。

## 不做的事

- 不改 Deno 运行时 flags（`--allow-read/write=workspace` 保持，使用闭区间不带宽）。
- 不改 StaticValidator 的路径/穿越检查（继续作为防线）。
- 不处理「技能激活期间 write_file/edit_file 白名单」——那是另一个机制（allowed-tools 默认策略），单独跟进。

## 验证

1. `cargo test script_runtime`（或 `cargo test script`）全绿，重点看新增的相对导入用例。
2. `cargo build` 通过。
3. 若环境允许，端到端：给 pptx 技能的 SKILL.md 补 allowed-tools（含 `write_file`/`edit_file`/`run_script`/只读工具），新建会话让技能建立 `slides/slide-XX.ts` 多文件并用 `import from './slide-XX.ts'` 编译，确认不再报「未授权的依赖」。
4. 视 CI 习惯跑 `facai-selfcheck`（契约同步 + 编译校验）确认无回归。