# CLAUDE.md

本文件是项目级常驻指令。模块细节遵守目标文件路径上最近的 `CLAUDE.md`；非常驻内容按文末「文档地图」按需加载。

## 项目定位与不可违背约束

**slTerminal** — 面向 Windows 10/11、面向所有 AI CLI 调优的通用终端模拟器。

- Windows 原生跑 AI CLI（不走 WSL）；单窗口单实例；仅暗色模式；渲染 GPU 加速。
- 默认 shell：PowerShell 7（`pwsh.exe` → `powershell.exe` → `cmd.exe` 回退）。
- 复制 = `Ctrl+Shift+C`（`Ctrl+C` 保留为中断，供 AI CLI 取消）。

## 开发取向（未来最优）

长期迭代、无 deadline 项目：所有开发决策以**未来最优**为准——宁要未来的正确与简洁，不迁就历史包袱与既有妥协。权衡取舍时不计成本项：

- **git 历史**：允许大重构/重写/改名，不因破坏历史脉络而否决。
- **改动工作量**：允许为长远正确投入短期成本，不因「改动量大」否决。
- **现状兼容**：允许 breaking change——DTO/接口/布局/存储形态一律按理想终态重设计，不做兼容过渡。

适用边界：

- **维护范围**：适用于日常开发与主动维护；发现缺陷可直接按理想终态修复。对外副作用与不可逆操作仍受授权边界约束。
- 对未来新决策生效；既有妥协重审一律以本原则为准，「动现状成本高/风险大」不再构成否决理由。
- **尽量不要豁免**：新决策与既有妥协优先按理想终态修复；豁免只保留给真正不可消除的边界（产品定位、操作系统/第三方限制、不可自动化面），且须写明根因与兜底层级。
- 不推翻：产品定位约束、用户已明确否决的方向、安全与正确性纪律（硬性开发约束、测试覆盖门禁）。

## 维护责任与协作

- **AI 长期拥有代码与设计**：代码、测试、脚本和开发文档由 AI 持续维护；架构、模块边界和实现取舍由 AI 在既定产品目标内负责。
- **主动维护**：发现缺陷、重复语义和不可持续结构时判断根因与长期影响，纳入当前开发或说明延期理由；不把旧实现当作不可挑战的约束。
- **文档面向人类**：说明文档帮助人类理解目标、决策原因、外部限制与操作边界，不复述代码可自证内容，也不成为第二份源码。
- **仍需尊重决策边界**：产品定位、用户明确否决的方向、安全与正确性纪律不因维护所有权而改变；对外发布、真实外部副作用和不可逆操作仍按授权执行。
- **交付可审计**：重要取舍在交付时说明；阻塞性故障先给出现象、根因与处理结果，不用 backlog 文件代替解决。

## 决策与红线（硬性开发约束）

- **依赖方向**：core 不依赖 app；渲染框架包禁入 core/hook 生产依赖；根 workspace 成员与 `architecture/dependencies.toml` 键集全等（`scripts/check_architecture.py` 机械强制）。
- **模块不穿透**：crate 内模块共享只经公开小接口/类型锚点；跨 crate 共享只经 core crate 公开 API；禁领域自建第二套读取/执行/写盘通道。
- **平台分支收敛**：Win32 调用只允许出现在 PTY/平台封装模块；业务模块的 `#[cfg(windows)]` 仅限无 Win32 调用的元数据分支，并优先改用运行时 `cfg!(windows)`。原因：平台差异单点可达、可测试。边界：新增业务条件编译须证明不含 Win32 调用。
- **GPUI 前台上限**：GPUI 前台线程禁止阻塞 I/O、网络、子进程等待；阻塞工作走 background executor 或专用线程，结果回前台更新状态并唤醒重绘。
- **线程与生命周期**：pane/PTY/窗口/托盘/watcher 的创建与销毁必须有显式所有权与 shutdown 路径；不留孤儿线程/句柄；跨线程只经有界通道，禁共享可变状态裸穿。
- **原子写**：文件型状态、设置与主题写盘 = 临时文件 + rename；数据库经引擎事务，日志经追加，均由唯一写通道包装。原因：半写与并发损坏必须集中处理。边界：设置写只经 `settings_store`/`audit`，写核心函数私有；不得把数据库或日志伪装成临时文件替换。
- **凭据红线**：真实凭据值禁止写入任何 git 追踪文件——代码、测试夹具、文档、脚本一律不行；测试与文档仅允许假值占位符（`sk-test` 形态）。真实凭据只存 Windows 凭据管理器；token/key 不出凭据域，日志/错误消息禁插值。
- **审计通道**：安全写事件与哈希对账只经 `tracing` target `audit`；事件字段只含 `operation/path/source/result` 与 `expected/actual` 指纹，禁插值凭据值或文件内容。
- **配色单点**：颜色定义于主题/设置体系，组件经语义 token 引用，禁硬编码颜色；仅暗色。新增方案/色值须提供完整语义 token 映射；不做对比度校验、不提示、不自动回退。
- **布局单点**：项目布局只经 `slterm_workspace` 的 `ProjectLayout` 规范 DTO 转换存取；禁第二套序列化或绕过 `ProjectSnapshot`。
- **面板封闭**：面板内容与侧栏视图为封闭枚举（`PanelContent`/`SideViewId`），持久视图类型为封闭 `ViewKeyKind`；新增类型须在单一注册点登记，恢复时过滤未知类型。
- **测试覆盖**：改动的代码可自动化部分必须添加全量自动化测试用例覆盖；不可自动化部分须在 `.claude/docs/testing/exemptions.md` 登记豁免原因与兜底层级，禁止未登记豁免。
- **隐式不变量**：设计、实现、重构与缺陷修复必须显式处理改动涉及的隐式前提：能证明则保留可靠依据，发现反例则按根因修复并补自动化测试或登记豁免；不得把症状当原因，也不得让假设沉默依赖调用方。原因：未写出的正确性前提会随重构与边界变化静默失效。边界：处理规范、批量审计流程与记录规则见 `.claude/docs/architecture/invariants.md`；具体不变量证据落在测试、断言、门禁或就近文档，不维护集中清单。
- **门禁常挂**：提交前全部门禁全绿；禁名词表只允许 `slTerminal`/`slterm`，旧品牌名不得回流。完整矩阵见 `.claude/docs/operations/commands.md`。

## 文档规范

- **收录判定**：跨多个模块适用、或每次会话必需的指令入本文件；仅触碰某模块才需要的归该模块子路径 `CLAUDE.md`；跨模块且非常驻的归 `.claude/docs/`。
- **常驻凝练**：`CLAUDE.md` 只记每次会话必需且代码不可自证的决策；实现级约束迁代码注释；同一事实跨文档单点保留。
- **临时文档目录**：`temp/` 只存放临时文件，使用完成后整体删除；其他文件禁止引用 `temp/` 下的文件。长期文档归 `.claude/docs/`、模块 `CLAUDE.md` 与 `GLOSSARY.md`。
- 其余细则——代码自证、快照数字、行号引用、短标识符、三段式、事实防腐、子文件维护——见 `.claude/docs/operations/doc-style.md`。

## 架构与依赖

单进程、单窗口：GPUI 壳拥有全部 UI 状态与 OS 访问；无 WebView、无 IPC、无 Node 运行时。依赖方向 application → core；`slterm_hook` 是独立小进程桥，不被 app 依赖。方向由 `architecture/dependencies.toml` 机械强制。

workspace 成员、ownership、类型锚点、错误信封、数据目录与命名见 `.claude/docs/architecture/overview.md`。

## 验收与测试

- 定向测试必须走显式 `lib_tests` target；平台 target（`pty_integration_tests`、`windows_console_startup` 等）按其名称独立执行；禁止 `--lib` 或裸 filter 直打默认 lib target。
- 不可自动化面必须登记豁免。
- 提交前全部门禁全绿；分层、隔离与完整命令见 `.claude/docs/testing/strategy.md` 与 `.claude/docs/operations/commands.md`。

## 操作

- 构建：`cargo build -p slterm --bin slterm -p slterm_hook --bin slterm-hook`；验收用 `target/debug/slterm.exe` 实测，不走交互式 dev 模式。
- 定向测试：`cargo test -p <package> --test lib_tests <filter> -- --test-threads=1`（包名与目录名不一定相同）。
- 静态检查：`cargo clippy --workspace --all-targets`；`cargo fmt --all -- --check`。
- 门禁：`python scripts/check_all.py`（本地聚合全部 Python 静态门禁）；CI 分步执行以保留失败归因。
- 完整命令矩阵见 `.claude/docs/operations/commands.md`。

## 发布

正式发布只走 `scripts/release.ps1 -Version <X.Y.Z>`；发布链、清单合同、体积预算与合规落点见 `.claude/docs/release/packaging.md`；发布前按 `scripts/release-checklist.md` 人工核验。

## 文档地图

- `GLOSSARY.md` — 领域术语表。
- `.claude/docs/architecture/overview.md` — 架构总览、workspace ownership、类型锚点、错误信封、数据目录。
- `.claude/docs/architecture/invariants.md` — 隐式不变量的识别、证明与反例修复、机械化与批量审计规范。
- `.claude/docs/architecture/provenance.md` — 上游基线、fork 与旧栈删除沿革。
- `.claude/docs/testing/strategy.md` — 测试分层、隔离、串行、命名与防复发。
- `.claude/docs/testing/exemptions.md` — 不可自动化测试面与条件跳过登记。
- `.claude/docs/release/packaging.md` — 发布链、体积预算、合规与首发核验证据。
- `.claude/docs/operations/commands.md` — 完整命令矩阵。
- `.claude/docs/operations/doc-style.md` — 统一文档模板与维护规则。
- `release-notes/` — 按版本发布说明。
