# ADR-011：ag-console 排除代码治理与 review 范围

> **状态**：Accepted
> **日期**：2026-08-09
> **取代**：无
> **被取代**：无
> **关联决策**：ADR-004（web-panel 前端管线独立化——同为前端但治理策略不同）

---

## 背景与问题

- `ag-console/` 是引入项目的 Web 端调试控制台，基于 Next.js 15 + React 19 + CopilotKit + AG-UI 构建，用于在浏览器侧对接 Rust 后端的 AG-UI 流式输出（ADR-007）进行联调与调试。
- 后续会涉及「两边接线」工作：Rust 网关侧的协议适配（SSE / AG-UI 事件序列化）与 ag-console 侧的渲染对接。这类改动通常是 Rust 侧为主、前端侧为辅。
- ag-console 定位为调试工具而非生产前端产品，初始接线完成后改动频率预期较低。
- 项目现有治理体系（`selfcheck.sh` 门禁、pre-commit hook、mas-review）均围绕 `src/**/*.rs` 与 `.agents/` 构建。若将 ag-console 纳入同一套治理，需要为 TS/React 工具链额外建设检查管线（类似 ADR-004 为 web-panel 规划的独立 TS 管线），但 ag-console 改动稀少、以调试为目的，投入治理基建的收益极低。

## 决策

- **ag-console 不纳入代码治理与 review 范围**：不为其建设独立 TS 管线，selfcheck 不扫描，pre-commit 不拦截，mas-review 不覆盖。
- **双向改动时的治理边界**：当同一次任务同时涉及 Rust 与 ag-console 改动时，**仅将 Rust 侧纳入代码治理与 review 范围**，ag-console 侧不做任何自动化校验或人工 review。
- **提交拆分**：涉及 ag-console 的变更与 Rust 变更**分两个批次提交**，各自独立 commit，避免混入同一提交导致治理边界模糊。

| 备选方案 | 优点 | 缺点 | 结论 |
|---------|------|------|------|
| A. ag-console 完全排除治理（本决策） | 零治理开销，提交流程清晰 | 前端无自动化验证 | 采纳 |
| B. 与 web-panel 一致，延后接入独立 TS 管线（ADR-004 模式） | 有验证覆盖 | ag-console 改动稀少，管线建设投入产出比低 | 放弃 |
| C. 纳入 Rust 现有 selfcheck 范围 | 统一门禁 | TS/React 与 Rust 检查耦合，互相增加噪音 | 放弃 |

## 理由

1. **投入产出比**：ag-console 定位为调试控制台，初始接线完成后预期改动极少；为其建设独立 TS 管线（类型检查 / 构建 / lint）属于过早优化，维护成本高于收益。
2. **职责隔离**：Rust 侧是生产主体，承载行为契约、数据一致性、架构红线等强约束；ag-console 是消费端调试工具，其错误不传导到后端核心逻辑。将治理资源集中在 Rust 侧更合理。
3. **与 ADR-004 的差异**：web-panel 是面向用户的正式前端产品（有验收需求），因此 ADR-004 在开发启动时规划独立管线；ag-console 是内部调试工具，无验收压力，治理策略更轻。
4. **提交拆分降低风险**：分批提交使 Rust 变更可被 pre-commit / CI 独立验证，前端变更不触发门禁、不产生干扰，失败归因清晰。

## 正面后果

- 治理边界清晰：Rust 代码始终走完整自检与 review，ag-console 零治理开销。
- 提交流程规范：两边改动天然分离，避免前端文件触发或干扰 Rust 门禁。
- 开发流程轻量：ag-console 接线工作无需等待任何门禁即可推进。

## 负面后果与缓解

- ag-console 无自动化验证，前端构建/类型错误不会被门禁捕获。
  - 缓解：开发者本地运行 `next build` / `tsc` 自行确认；ag-console 作为调试工具，错误影响面仅限调试体验，不影响生产后端。
- 协议适配（接线）错误可能只在运行时暴露。
  - 缓解：AG-UI wire 格式（ADR-007）以 Rust 侧的事件序列化为契约源头，ag-console 作为消费端对齐；契约正确性由 Rust 侧 review 保证。
- 治理边界需团队共识遵守（无技术强制）。
  - 缓解：本决策在 `decisions/README.md` 索引登记，mas-review / mas-selfcheck 执行时以本 ADR 为依据跳过 ag-console。

---

## 修订记录

| 日期 | 变更摘要 |
|------|---------|
| 2026-08-09 | 初次建档：ag-console 排除代码治理与 review 范围，两边改动仅校验 Rust 且分批提交 |
