# 拆分「写入白名单」与「产物展示白名单」（ts/py 等脚本可写但不上展示）

## Context

当前 `src/shared/policy/artifact.rs` 的 `ALLOWED_ARTIFACT_EXTENSIONS` 与
`is_allowed_artifact_extension()` 是**单一集合**，被四处共用：

| 调用点 | 文件 | 用途 |
|---|---|---|
| `write_file` 写入校验 | `src/agent/tool/builtin/data.rs#L209` | 允许大模型**写** |
| `edit_file` 写入校验 | `src/agent/tool/builtin/data.rs#L311` | 允许大模型**改** |
| workspace walker 产物收集 | `src/agent/loop_engine.rs#L826` | 收集为产物**展示给用户** |
| media 产物下载展示 | `src/gateway/handler/business/media.rs#L67` | 通过 `/media` **展示给用户** |

问题：`ts`/`tsx`/`js`/`py`/`pyc` 是脚本类，用户希望**允许大模型写**，但**不想把它们作为产物展示给用户**。当前一份清单无法表达这一区分（脚本既被写入白名单放行，又被 walker 收集、被 media 暴露）。

**目标**：拆分为两套口径——
- **写入白名单**（write_file / edit_file）：保持现状，含全部 `ts tsx js py pyc`。
- **展示白名单**（walker 收集 + media 下载）：排除全部脚本类，保留文档/表格/PPT/图片等呈现类
  `md json html svg pptx ppt xlsx xls pdf docx doc`。

用户已确认两处边界决策：
1. media 介质也排除脚本（彻底不向用户展示，含 `/media` 下载）。
2. 排除全部脚本类扩展名 `ts tsx js py pyc`。

## 实现方案（推荐：写入为主、展示=写入−脚本 派生）

符合 ADR-043「唯一事实源」精神：**写入白名单保持唯一定义**，展示口径从写入口径派生（不维护第二份独立常量，避免漂移）。

### 1. `src/shared/policy/artifact.rs`（核心）

- 保留 `ALLOWED_ARTIFACT_EXTENSIONS` 与 `is_allowed_artifact_extension()`，语义收敛为**写入侧**（write_file / edit_file / media 读取判定不变），仅更新模块注释。
- 新增脚本类排除集合与展示判定函数：
  - `const SCRIPT_DISPLAY_EXCLUDED_EXTENSIONS: &[&str] = &["ts", "tsx", "js", "py", "pyc"];`
    （注释注明与 `policy/script.rs` 的 `DENO_ALLOWED_SCRIPT_EXTENSIONS` + `PY_ALLOWED_SCRIPT_EXTENSIONS` 语义一致 = 可执行脚本全集合）
  - `pub fn is_allowed_display_artifact_extension(path: &str) -> bool`
    = `is_allowed_artifact_extension(path) && !为脚本扩展名`。

### 2. 展示侧调用点换用新判定函数

- `src/agent/loop_engine.rs#L801,L826` `collect_artifact_files`：`is_allowed_artifact_extension` → `is_allowed_display_artifact_extension`（walker 不收集脚本）。
- `src/gateway/handler/business/media.rs#L67`：`is_allowed_artifact_extension` → `is_allowed_display_artifact_extension`（media 不展示脚本）。
  `media.rs#L20` 的 import 同步。

写入侧 `data.rs#L209,L311` **保持不变**（写入口径允许脚本）。

### 3. 契约 / 架构文档同步

- `spec/agent-contract.md#L484、L762`：产物收集改为「展示白名单（排除脚本类）」；补一句 write_file 写入侧仍用完整写入白名单。
- `spec/api-contract.md#L471`：media 白名单列出去的 `ts tsx js`，改为展示白名单（md/json/html/svg/pptx/ppt/xlsx/xls/pdf/docx/doc）。
- `spec/auth-contract.md#L152`：同上（去掉 ts/tsx/js，收敛为展示白名单）。
- `ARCHITECTURE.md#L132`：登记展示白名单判定唯一事实源为 `shared/policy/artifact.rs`，增补一条 grep 校验命令。

### 4. 测试

- `src/test/unit/artifact_path.rs`：新增 `is_allowed_display_artifact_extension` 用例——
  - 放行：`file.md` / `file.html` / `file.svg` / `file.pptx` / `file.pdf` / `file.xlsx` / `file.doc` 等呈现类；
  - 拒绝：`file.ts` / `file.tsx` / `file.js` / `file.py` / `file.pyc`（脚本类被排除）；非白名单类型 `file.env` 等。
- 保留 `is_allowed_artifact_extension`（写入侧）既有用例不变（它仍放行 ts/py）。
  > **注意**：现有 `产物类型白名单校验` 用例 `bad` 含 `"file.py"`，而当前 `ALLOWED_ARTIFACT_EXTENSIONS` 已含 `py`。核对该用例与当前常量是否语义冲突，必要时修正为「写入侧放行脚本」的断言，并以展示侧用例表达「脚本不放行展示」。

## 受影响文件清单

- `src/shared/policy/artifact.rs`（新增展示判定）
- `src/agent/loop_engine.rs`（walker 换用展示判定）
- `src/gateway/handler/business/media.rs`（media 换用展示判定 + import）
- `src/test/unit/artifact_path.rs`（新增展示白名单用例）
- `spec/agent-contract.md`、`spec/api-contract.md`、`spec/auth-contract.md`、`ARCHITECTURE.md`（契约/架构同步）

## 不在本次改动范围

- write_file / edit_file 写入白名单内容本身不变。
- 提示词中写入白名单的拼接逻辑不变（暂不新增展示白名单提示词）。
- 是否补建 `decisions/044-*.md` ADR 决策档：属行为契约变更，按项目 `facai-decision` 惯例建议补档，但**需用户确认**后再执行（见下）。

## 验证

1. 单元测试：`cargo test --lib artifact_path`（新旧判定函数用例全绿）。
2. 编译 + 全量回归：`cargo check`、`cargo test --lib`、`cargo clippy`。
3. 依赖方向核查：`shared/policy` 仍为叶子，gateway/agent → shared 合法；不产生 `shared/schema` → `shared/policy` 引用。
4. 契约同步校验（`facai-selfcheck` 行为契约同步项）通过。