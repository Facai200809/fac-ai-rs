# 步骤 5：行为契约同步

> 文件：`spec/agent-contract.md`
> 依赖：全部步骤

---

## 目标

将「工具调用 comment 字段」写入行为契约，明确注入 / 豁免 / MCP 透传三条 MUST 边界，使后续代码变更可被 `facai-selfcheck` 契约同步检查校验。

---

## 模块结构

```
spec/
└── agent-contract.md     ← §3 Tool 系统 内在工具 schema 段落新增 comment 契约
```

---

## 待新增契约内容（伪章程）

在 `spec/agent-contract.md` §3「Tool 系统」的工具 schema / 描述相关小节后新增：

```markdown
### 工具 comment 字段（ADR-045）

- 注入 LLM 的 `tool_specs` 中，除 `finish` / `ask_user` / `activate_skill` 外的工具，
  其参数 schema **MUST** 包含可选 `comment`（string，说明本次调用意图），**MUST NOT** 加入 `required`。
- schema 已自带同名 `comment` 属性时 **MUST** 保留其原语义，**MUST NOT** 覆盖。
- MCP 工具转发远端前 **MUST** 剥离平台注入的 `comment`；仅当远端 schema 声明同名 `comment` 参数时 **MUST** 原样透传。
- MCP 工具的提示词语义说明 **MUST** 跟随远端描述（`[MCP: {server}] {remote.description}`），**MUST NOT** 追加平台 comment 说明文案。
- `comment` 随调用参数进入工具审计（`ToolExecRecord.args`），用于排障与意图归因。
```

---

## 调用关系

```
本计划实现 ➜ 更新 spec/agent-contract.md §3 ➜ facai-contract 核对（无冲突） ➜ facai-selfcheck 契约同步检查通过
```

---

## 设计要点

1. **契约表述为行为边界**：只写 MUST / MUST NOT，不写实现（注入函数 / McpTool 字段名等归代码），符合「spec 描述行为、ADR 描述决策」分工。
2. **与 ADR-045 逐条对应**：豁免集、幂等、MCP 剥离 / 透传、提示词语义、审计落点五条一一映射，契约可追踪到决策依据。
3. **审计落点显式声明**：comment 进 `ToolExecRecord.args` 是既有行为（args 全量入库），契约点明它是意图审计载体，避免未来被误清洗。