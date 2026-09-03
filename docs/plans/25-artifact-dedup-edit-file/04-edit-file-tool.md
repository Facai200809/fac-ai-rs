# 步骤 4：edit_file 工具

> 文件：`src/agent/tool/builtin/data.rs` + `src/agent/tool/builtin/mod.rs`
> 依赖：[步骤 2](./02-overwrite-dedup-register.md)

---

## 目标

新增 `edit_file` 工具：对 workspace 白名单文件做**行区间替换**与**old→new 查找替换**两种精准编辑；声明 `produces_artifact() = true`，完整成功后复用步骤 2 的产物登记（写入已登记路径走 `artifact-updated` 覆盖语义，否则首次登记）。

## 模块结构

```
src/agent/tool/builtin/
├── data.rs   ← 新增 pub struct EditFileTool（与 WriteFileTool 同文件）
└── mod.rs    ← register_builtin_tools() 注册（write_file 之后）
```

## 核心定义

```rust
pub struct EditFileTool;

impl EditFileTool {
    /// 应用查找替换：old 必须命中；replace_all=true 全替换，false 仅首个。
    /// 返回是否命中（None = 未命中，调用方报错）。
    fn apply_replace(content: String, old: &str, new: &str, replace_all: bool) -> Option<String> { ... }
    /// 应用行区间替换：start_line/end_line（1-based 含），将 [start-1, end) 行替换为 new（可为多行/空串）。
    fn apply_line_range(content: &str, start_line: usize, end_line: usize, new: &str) -> Result<String, String> { ... }
}

#[async_trait::async_trait]
impl Tool for EditFileTool {
    fn name(&self) -> &str { "edit_file" }
    fn description(&self) -> &str { "修改 workspace 内的已有文件（md/json/html/ts/tsx/svg）。支持两种互斥编辑模式：① 查找替换：传 old+new（old 必须命中，replace_all 控制全替换/仅首个）；② 行区间替换：传 start_line+end_line+new（1-based 含端点），将这几行替换为 new（可为多行，空串即删行）。" }
    fn schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "path":   { "type": "string", "description": "workspace 内的相对路径" },
                "old":    { "type": "string", "description": "查找替换模式：要查找的旧文本（必须命中，否则报错）" },
                "new":    { "type": "string", "description": "替换为目标文本（space行模式可为多行；空串表示删除目标）" },
                "start_line": { "type": "integer", "description": "行区间模式：起始行号（1-based，含）" },
                "end_line":   { "type": "integer", "description": "行区间模式：结束行号（1-based，含）" },
                "replace_all": { "type": "boolean", "default": false, "description": "查找替换模式：true 替换全部匹配，false 仅第一处" }
            },
            "required": ["path"]
        })
        // oneOf 约束（互斥模式）在 schema 用 anyOf/oneOf 表达；运行时二次校验兜底
    }
    fn read_only(&self) -> bool { false }
    fn produces_artifact(&self) -> bool { true } // ADR-034：编辑产物复用覆盖登记

    async fn call(&self, args, ctx) -> ToolResult {
        // 1. path 校验：resolve_workspace_path + is_allowed_artifact_extension（与 write_file 共用）
        // 2. 全量读文件：读取失败（不存在/IO）→ ToolResult::error("读取失败：文件不存在或不可读")
        // 3. 模式判定与编辑：
        //    - old 存在 → 查找替换：apply_replace；未命中 → error("未找到目标文本")
        //    - 否则 → 行区间：start_line/end_line 必须存在且 1<=start<=end<=行数，否则 error("行号越界")
        // 4. 全量写回：tokio::fs::write → ToolResult::ok(format!("已修改：{path}（{旧→新字节}）"))
    }
}
```

## 调用关系

```
ToolRegistry（builtin/mod.rs 注册 edit_file）
   └─► LoopEngine DISPATCH → EditFileTool::call
         ├─ 校验路径/白名单（复用 shared::artifact 工具）
         ├─ 读全量 → 编辑（查找替换 | 行区间）→ 写回
         └─ 完整成功 → register_written_artifact（LoopEngine 侧，依据 produces_artifact）
```

## 设计要点

1. **复用白名单与路径校验**：`resolve_workspace_path` / `is_allowed_artifact_extension` 与 `write_file` 同一套（shared 下沉，避免漂移）；`edit_file` 不引入新校验面。
2. **产物复用 `produces_artifact()` + `args["path"]`**：`artifact_rel_path` 已按工具名查 registry `produces_artifact()` 并从 `path` 参数推导相对路径——`edit_file` 声明 `true` 即可复用全部产物登记逻辑（plan 20 决策 4：以 trait 标记而非工具名字符串比较）。
3. **互斥模式校验**：schema 用 `anyOf` 表达（old+new 或 start/end+new）；运行时二次判定 `old` 是否给出，避免 LLM 参数缺失导致歧义（无 `old` 且无行号 → error）。
4. **`old` 必须命中**：防内容漂移时静默改错文件；报错由模型自我修正，不加自动猜测逻辑。
5. **对比方案（放弃重写写入）**：不在 `write_file` 上叠加编辑模式——`write_file` 语义是"全量覆盖"，`edit_file` 语义是"精准修改"，两者职责分离对工具描述/模型选择更清晰。
6. **行号规范**：1-based、含端点，与常见编辑器一致；`new` 为空串表示删行（边界：删除全部行得到空文件仍合法）。