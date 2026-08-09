# 10-ArtifactSink 产物流拦截器 — 实现计划

> **决策依据**：[ADR-013](../../../decisions/013-artifact-sink.md) | [设计方案](../../design/artifact-sink-产物流拦截方案.md)
> **目标**：在不改变主流式管道的前提下，旁路监听工具调用流，按 DSL 规则匹配并转译为自定义产物事件（AG-UI RAW）

## 步骤总览

| 步骤 | 文件 | 标题 | 依赖 |
|------|------|------|------|
| 01 | [01-wire-types.md](./01-wire-types.md) | AguiEvent::Raw + AgentStreamEvent::Custom + on_event 翻译 | 无 |
| 02 | [02-rule-data-layer.md](./02-rule-data-layer.md) | ArtifactRule DTO + Entity + Migration + Reader | 无 |
| 03 | [03-json-extractor.md](./03-json-extractor.md) | JSON 增量解析状态机 | 无 |
| 04 | [04-artifact-processor.md](./04-artifact-processor.md) | 跟踪状态机 + 匹配逻辑 | 02, 03 |
| 05 | [05-artifact-sink.md](./05-artifact-sink.md) | ArtifactSink 装饰器（mpsc channel） | 01, 04 |
| 06 | [06-assembly-integration.md](./06-assembly-integration.md) | 装配集成（repl.rs） | 02, 05 |
| 07 | [07-tests.md](./07-tests.md) | 单元测试 + 集成测试 | 全部 |

## 依赖关系图

```
01 (wire types) ─────────────────────────────┐
                                              ├──► 05 (ArtifactSink) ──► 06 (装配)
02 (rule data) ──┬──► 04 (processor) ─────────┘
03 (json) ───────┘
                                                    07 (测试) ← 全部
```

## 验收标准

- [ ] `AguiEvent::Raw` 变体存在且序列化为 `{"type":"RAW","event":{...},"source":"artifact"}`
- [ ] `AgentStreamEvent::Custom` 变体存在且 `on_event` 正确翻译为 `Raw`
- [ ] `agent_artifact_rules` 表创建，CRUD 通过 gateway 接口可用
- [ ] JSON 增量解析器能从碎片化 JSON 中提取指定字段值
- [ ] ArtifactProcessor 状态机正确流转（idle→pending→active→done）
- [ ] ArtifactSink emit 不阻塞主流（mpsc channel 非阻塞 send）
- [ ] 规则为空时不装配 ArtifactSink（零开销）
- [ ] 产物事件使用独立 artifact_id，不复用 tool_call_id
- [ ] 全部测试通过 + cargo check 零错误
