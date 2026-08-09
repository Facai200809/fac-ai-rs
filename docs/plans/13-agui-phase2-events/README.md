# AG-UI Phase 2 事件能力实现计划

> **目标**：为 AG-UI 协议 Phase 2 的 4 项能力（Interrupt/Resume、TOOL_CALL_RESULT、MESSAGES_SNAPSHOT、STATE_SNAPSHOT/DELTA）补全 wire 类型、翻译层和集成逻辑，使前端能消费工具执行结果、处理人机协同审批、断线重连恢复消息历史。
>
> **验证命令**：`cargo test` 全量通过 + `mas agent run "测试" --conversation-id N` 终端交互验证

---

## 架构总览

本计划分 3 个批次，按优先级递进实现：

```
批次 1（P2-01 + P2-02）：Interrupt/Resume + TOOL_CALL_RESULT
  └─ 核心价值：前端可见工具结果 + 人机协同审批闭环

批次 2（P2-04）：MESSAGES_SNAPSHOT
  └─ 核心价值：断线重连恢复消息历史

批次 3（P2-03）：STATE_SNAPSHOT / STATE_DELTA
  └─ 核心价值：双向状态同步（需先定义状态模型）
```

### 最终文件结构

```
src/shared/schema/
├── agui.rs          ← 新增 AguiOutcome::Interrupt + AguiInterrupt + AguiEvent::ToolCallResult/MessagesSnapshot/StateSnapshot/StateDelta
└── stream.rs        ← 新增 AgentStreamEvent::Suspended / ToolResult / MessagesSnapshot / StateSnapshot / StateDelta

src/agent/
├── provider/
│   └── stream_sink.rs  ← on_event 新增 5 个翻译分支
├── loop_engine.rs      ← run() 挂起分支 + dispatch_tools 后发布 ToolResult
└── session.rs          ← （无改动，SuspendedCall 已就绪）

src/gateway/
└── service/
    └── sse.rs          ← is_terminal() 兼容 interrupt outcome + MESSAGES_SNAPSHOT 推送入口

src/test/unit/
├── agui_sink.rs        ← 新增 Interrupt / ToolResult / MessagesSnapshot 翻译测试
└── repl_stream.rs      ← 新增事件渲染测试（interrupt 展示提示、tool_result 展示结果）

spec/
└── agent-contract.md   ← §6 补充 Phase 2 事件映射行
```

---

## 步骤索引

| 步骤 | 文件 | 内容摘要 | 依赖 |
|:----:|------|---------|:----:|
| 01 | [01-wire-types.md](./01-wire-types.md) | AG-UI wire 类型 + 内部事件变体定义 | 无 |
| 02 | [02-sink-translation.md](./02-sink-translation.md) | stream_sink.rs 翻译层新增分支 | 01 |
| 03 | [03-interrupt-integration.md](./03-interrupt-integration.md) | LoopEngine 挂起→Suspended 事件 + SSE 终态兼容 | 01, 02 |
| 04 | [04-tool-result.md](./04-tool-result.md) | LoopEngine dispatch_tools 后发布 ToolResult | 01, 02 |
| 05 | [05-messages-snapshot.md](./05-messages-snapshot.md) | SSE 连接建立时推送历史消息快照 | 01, 02 |
| 06 | [06-tests-contract.md](./06-tests-contract.md) | 单元测试 + 契约同步 + 验收 | 01-05 |

---

## 依赖关系图

```
01-wire-types（基础类型）
    │
    ├──► 02-sink-translation（翻译层）
    │        │
    │        ├──► 03-interrupt-integration（可并行开发）
    │        │
    │        ├──► 04-tool-result（可并行开发）
    │        │
    │        └──► 05-messages-snapshot（可并行开发）
    │                  │
    └──────────────► 06-tests-contract（汇聚验收）
```

> 步骤 03/04/05 之间无强依赖，可并行开发。步骤 06 依赖全部前置步骤。

---

## 约定

- **依赖方向**：`agent → shared`，`gateway → shared`，`worker → shared, agent(仅接口)`
- **import 风格**：绝对路径 `use crate::shared::schema::agui::...`
- **命名规范**：wire 字段 camelCase（serde 映射），Rust 侧 snake_case
- **注释语言**：中文 doc comment
- **测试归口**：纯函数测试放 `src/test/unit/`，集成测试放 `src/test/integration/`
