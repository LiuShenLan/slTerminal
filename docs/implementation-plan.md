# 修复任务执行计划

> 临时工作文档；按阶段推进，每阶段门禁全绿后提交。规格真值源为 `docs/fix-requirements.md`。

## 阶段

1. 新建终端入口（页签「+」、空布局 CTA、失败提示）
2. 侧栏文本裁切与行高
3. 文件浏览器搜索栏移除与死代码清理
4. 套餐余量独立页、状态展示与任务行摘要
5. 编辑器光标、装饰与语法高亮连续性
6. Markdown 渲染、状态与围栏代码着色
7. Diff 面板完整重建、固定文本语法与保存冲突
8. Agent 历史路径分组、logo、刷新与清理
9. 应用全局缩放与全部联动面
10. Agent 文件授权、可写能力、共享配置与审计
11. 关闭流程、Hooks 停用/退出卸载与失败面
12. 跨主题收尾、文档同步与全量门禁

## 当前进度

- 进行中：阶段 12
- 已完成：阶段 1（新建终端入口）、阶段 2（侧栏文本裁切）、阶段 3（文件浏览器搜索栏移除）、阶段 4（套餐余量独立页与状态展示）、阶段 5（编辑器光标、装饰与高亮连续性）、阶段 6（Markdown 渲染、状态与围栏代码着色）、阶段 7（Diff 面板完整重建、固定文本语法与保存冲突）、阶段 8（Agent 历史路径分组、logo、刷新与清理）、阶段 9（应用全局缩放与全部联动面）、阶段 10（Agent 文件授权、可写能力、共享配置与审计）、阶段 11（关闭流程、Hooks 停用/退出卸载与失败面）

## 每阶段收尾

- 定向测试全绿。
- `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets`、架构/文档/禁名门禁按改动范围全绿。
- 提交信息面向用户可见行为，不推送。
- 更新本文件「当前进度」。

## 测试环境备注

- `slterm_terminal` 的 `pty_integration_tests` 依赖真实 ConPTY；`conpty_resize_under_output_preserves_post_resize_tail` 曾在收尾阶段阻塞 8 小时（CPU 近零、日志停在用例名后）。全量门禁拆为 `cargo test --workspace --exclude slterm_terminal -- --test-threads=1` 与 `cargo test -p slterm_terminal --test lib_tests -- --test-threads=1`；`pty_integration_tests` 独立限时执行。

