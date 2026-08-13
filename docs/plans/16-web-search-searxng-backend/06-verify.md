# 步骤 6：编译与验证

> 依赖：全部步骤

---

## 目标

确认改动可编译、测试全绿、自检通过。

---

## 验证命令

```bash
cargo check                                   # 编译通过
cargo test --lib                              # 全量单元测试通过（新增 web_search/config/builtin_tools 用例）
bash .agents/skills/facai-selfcheck/scripts/selfcheck.sh --fast   # 依赖方向/测试归口/契约同步检查
```

---

## 通过标准

- `cargo check` 无错误。
- `cargo test --lib` 全绿（此前 624 通过 + 新增 web_search/config/builtin_tools 用例）。
- `facai-selfcheck` 无 FAIL（契约同步 §9 已更新，WARN 应清零或仅剩编译跳过 WARN）。
