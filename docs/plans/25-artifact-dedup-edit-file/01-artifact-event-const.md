# 步骤 1：产物事件常量

> 文件：`src/shared/schema/artifact.rs`
> 依赖：无

---

## 目标

新增"覆盖更新产物"的 RAW 事件 `event_type` 常量，与首次登记事件 `artifact-file-written` 并存。

## 模块结构

```
src/shared/schema/
└── artifact.rs    ← 新增常量（现有常量旁）
```

## 核心定义

```rust
/// write_file 工具名（既有）
pub const WRITE_FILE_TOOL: &str = "write_file";
/// 单发产物事件：首次登记（既有，ADR-028 决策 3）
pub const ARTIFACT_EVENT_TYPE: &str = "artifact-file-written";
/// 单发产物事件：覆盖登记（新增，ADR-034 决策 3——已登记 path 再次写入时发送，
/// 前端据此不新增产物卡片、按 path 更新）
pub const ARTIFACT_EVENT_UPDATED_TYPE: &str = "artifact-updated";
/// 产物事件产出方 source（既有，固定 "artifact"）
pub const ARTIFACT_EVENT_SOURCE: &str = "artifact";
```

## 调用关系

仅被 `loop_engine.rs::register_written_artifact` 消费（步骤 2）：

```
register_written_artifact → ARTIFACT_EVENT_TYPE | ARTIFACT_EVENT_UPDATED_TYPE
```

## 设计要点

1. **为何新增常量而非复用**：两次登记是不同语义（新建 vs 更新），事件类型必须区分，否则前端无法判断是否应新建产物卡片（用户明确诉求）。
2. **位置与 ADR-028 一致**：产物自定义 RAW 事件常量集中放 `shared/schema/artifact.rs`，不新增 `agui.rs` wire 类型（coding-rule §13 / ADR-028 决策 3）。
3. **零行为改动**：仅加一个常量，不改变任何既有路径；下一个步骤才消费它。