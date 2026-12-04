# 命令矩阵

> 构建、测试、静态检查、门禁与发布命令；工作区根即仓根，无 npm 工程，交付物无 Node 运行时；输入矩阵探针需要 Node。

## 决策与红线

- **构建**：`cargo build -p slterm --bin slterm -p slterm_hook --bin slterm-hook`；发布构建走 `scripts/release.ps1` 的同一 feature 图。
- **验收**：用 debug 构建产物 `target/debug/slterm.exe` 实测，不走交互式 dev 模式。原因：验收对象必须是实际交付形态。
- **全量测试**：本地日常全量拆为 `cargo test --workspace --exclude slterm_terminal -- --test-threads=1` 与 `cargo test -p slterm_terminal --test lib_tests -- --test-threads=1`；CI 全量为 `cargo test --workspace -- --test-threads=1`（含平台 target）。真实 `pty_integration_tests` 另起进程限时执行，不得与全量共用同一等待。串行执行是硬红线。
- **core 发布模式测试**：`cargo test --release --workspace --exclude slterm --exclude slterm_hook -- --test-threads=1`；覆盖调试断言关闭后的语义，排除集合与架构层一致。
- **定向测试**：`cargo test -p <package> --test lib_tests <filter> -- --test-threads=1`；包名与目录名不一定相同（如 `slterm_app` → `slterm`）。禁止 `--lib` 或裸 filter 直打默认 lib target。
- **虚拟窗口测试**：`cargo test -p slterm --test lib_tests --features gpui-test-support -- --test-threads=1`。
- **平台/真机测试**：`cargo test -p slterm_terminal --test pty_integration_tests -- --test-threads=1`；该 target 依赖真实 ConPTY，可能阻塞在 `ClosePseudoConsole` 冲刷，必须独立限时执行，超时终止并记录平台验证缺口；`cargo test -p slterm --test windows_console_startup -- --test-threads=1`。
- **静态检查**：`cargo clippy --locked --workspace --all-targets -- -D warnings`；`cargo clippy -p slterm --all-targets --features gpui-test-support -- -D warnings`；`cargo fmt --all -- --check`。
- **Runtime 合同门禁**：`cargo test -p slterm_runtime_protocol --features schema --test lib_tests -- --test-threads=1`；逐字节核对随包 schema 资产与生成器，CI 与发布前置均强制执行。
- **架构门禁**：`python scripts/check_architecture.py`。
- **文档策略门禁**：`python scripts/check_doc_policy.py full`；提交前可用 `staged`。
- **文档一致性门禁**：`python scripts/check_doc_consistency.py full`；校验链接与锚点、路径与符号引用、文档结构、术语表交叉引用、文档地图、vendor 提交锚与命令事实。
- **测试登记门禁**：`python scripts/check_test_registry.py full`；运行时跳过、`SLTERM_TEST_*` 门控与 `#[ignore]` 必须在豁免表条件跳过节登记。
- **代码红线门禁**：`python scripts/check_code_policy.py full`；校验业务模块 `cfg(windows)` 内无 Win32 调用、组件无硬编码颜色、文件写盘走白名单、凭据形态与前台阻塞白名单。
- **本地聚合门禁**：`python scripts/check_all.py`；串行运行上述全部 Python 静态门禁；CI 仍分步执行以保留失败归因。
- **许可核验**：`python scripts/check_licenses.py`；随包字体与 ConPTY 资产必须有许可文本与版权行。
- **随包运行时核验**：`python scripts/check_bundled_runtime.py`；固定 `slterm_terminal/vendor/conpty` 二进制 SHA256 与 x64 PE 架构。
- **依赖审计**：`cargo audit`（CI 常驻）；漏洞必须修复，告警按 `audit.toml` 策略分类。
- **禁名门禁**：`python scripts/check_brand_regress.py staged`；提交信息与推送由 `.githooks/` 三钩扫描。
- **git hooks 启用**：`git config core.hooksPath .githooks`（一次性）。
- **脚本门禁自测**：`python -m unittest discover -s scripts/tests -p "test_*.py"`。
- **打包钉测试**：`pwsh -File scripts/tests/package-release.tests.ps1`；`pwsh -File scripts/tests/windows-runtime.tests.ps1`。
- **输入矩阵**：`pwsh -File scripts/win32_input_matrix.ps1`；探针由 `scripts/win32_input_matrix_probe.cjs` 执行，需要 Node。
- **发布**：`pwsh -File scripts/release.ps1 -Version <X.Y.Z>`；要求 PowerShell 7。
- **发布核验**：`scripts/release-checklist.md` 人工全勾；「命令成功 ≠ 发布核验完成」。

## 验收与测试

- 提交前全部门禁全绿；完整门禁清单见本文件「决策与红线」。
- 全量测试与脚本钉测试不得并行。
- 测试策略与豁免规则见 `.claude/docs/testing/strategy.md` 与 `.claude/docs/testing/exemptions.md`。

## 操作

- 本地开发循环：`cargo build -p slterm --bin slterm -p slterm_hook --bin slterm-hook` → 运行 `target/debug/slterm.exe` → 定向测试。
- 发布循环：改版本与 CHANGELOG → `pwsh -File scripts/release.ps1 -Version <X.Y.Z>` → 人工核验清单。
- 脚本与环境细节见 `.claude/docs/release/packaging.md` 与 `scripts/CLAUDE.md`。
