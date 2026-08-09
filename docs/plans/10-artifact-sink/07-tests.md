# 步骤 07：测试

> **依赖**：全部步骤
> **测试文件位置**：`src/test/unit/`（单元测试）、`src/test/integration/`（集成测试）

## 1. JSON 增量解析器单测

**文件**：`src/test/unit/json_extractor.rs`

| 测试用例 | 输入 | 预期 |
|---------|------|------|
| 完整 JSON 提取字段 | `{"type":"class-plan","filename":"攻略.html"}` | extract_string("type") = "class-plan" |
| 截断 JSON 提取已有字段 | `{"type":"class-plan","file` | extract_string("type") = "class-plan" |
| 截断 JSON 字段值未闭合 | `{"type":"class` | extract_string("type") = None |
| 字段不存在 | `{"filename":"x"}` | extract_string("type") = None |
| 转义字符 | `{"type":"a\"b\\c"}` | extract_string("type") = `a"b\c` |
| 中文内容 | `{"content":"攻略内容"}` | extract_string("content") = "攻略内容" |
| 完整 JSON 解析 | `{"a":1,"b":"x"}` | try_parse_full = {"a":1,"b":"x"} |
| 非法 JSON | `{broken` | try_parse_full = None |

## 2. ArtifactProcessor 状态机单测

**文件**：`src/test/unit/artifact_processor.rs`

| 测试用例 | 流程 | 预期输出 |
|---------|------|---------|
| 匹配成功完整流程 | ToolStart(write_artifact_file) → 20×ToolDelta(累积 type=class-plan + content) → ToolEnd | start → content×N → end |
| tool_name 不匹配 | ToolStart(other_tool) → ToolDelta ×N → ToolEnd | []（空，无产物事件） |
| args 不匹配 | ToolStart(write_artifact_file) → 20×ToolDelta(type=data-report) → ToolEnd | [] |
| 积累不足未触发 | ToolStart → 5×ToolDelta → ToolEnd | []（delta_count < 阈值） |
| StreamError 清空 | ToolStart → 10×ToolDelta → StreamError | tracker 清空，无残留 |
| 多工具并发跟踪 | ToolStart(A) → ToolStart(B) → ToolDelta(A) → ToolDelta(B) → ToolEnd(A) → ToolEnd(B) | 各自独立匹配和输出 |
| 独立 artifact_id | 匹配成功的两次 start 事件 | artifact_id 不同 |

## 3. ArtifactSink 装饰器单测

**文件**：`src/test/unit/artifact_sink.rs`

| 测试用例 | 验证点 |
|---------|--------|
| 主流先于旁路 | 用 NoopSink 或 mock inner，验证 emit 返回时 inner 已收到主流事件 |
| 旁路非阻塞 | emit 不等待旁路处理完成（旁路在独立 task） |
| Custom 事件回注 | 旁路匹配成功后 inner 收到 Custom 事件 |
| 规则为空行为 | ArtifactSink 不装配时 RedisStreamSink 直接工作 |

## 4. wire 层翻译单测

**文件**：`src/test/unit/agui_schema.rs`（追加）

| 测试用例 | 验证点 |
|---------|--------|
| Custom → Raw 序列化 | `{"type":"RAW","event":{"type":"artifact-class-plan-start","artifactId":"..."},"source":"artifact"}` |
| AguiEvent::Raw 字段 | event 为 Value、source 为 "artifact" |

## 5. 集成测试

**文件**：`src/test/integration/artifact_sink_e2e.rs`

| 测试用例 | 验证点 |
|---------|--------|
| 端到端产物事件 | 模拟 genai 流 → ArtifactSink → 验证 redis channel 收到标准事件 + RAW 产物事件 |
| 无规则降级 | tenant 无规则时，仅标准事件，无 RAW 产物事件 |

### 验证点
- 单元测试覆盖 JSON 解析、状态机、装饰器、wire 翻译
- 字符边界安全测试（中文 content 截断不 panic）
- 测试代码归口 `src/test/`（test-rule 规范）
