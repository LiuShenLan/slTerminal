# 脚本族：构建、打包与门禁

> 本地发布链、门禁与工具箱脚本；全部 `.ps1` 要求 PowerShell 7，Python 用 conda `claude` 环境，输入矩阵探针需要 Node。

## 决策与红线

- **发布链与包装合同**：发布入口、步骤顺序、清单合同、新鲜度、应用图标、版本命名、isl pin 与 GUID 契约见 `.claude/docs/release/packaging.md`；本文件只保留脚本实现约束。
- **发布构建纪律**：正式路径禁止绕过共享构建；`-SkipBuild` 只能由 `release.ps1` 在完成共享构建后传给子脚本；`-AllowStale` 仅限脚本自测与发布彩排。发布包必须来自全新构建。
- **版本零硬编码**：版本缺省回读 `slterm_app/Cargo.toml`；`installer.iss` 的所有版本/布局参数经 ISCC `/D` 注入。
- **凭据红线**：脚本、iss、夹具中禁止出现任何真实 token/key；测试与文档只允许假值占位符。
- **原生静态链接**：`.cargo/config.toml` 强制 dav1d 内部构建与 static 链接；`vendor/dav1d-sys` 仅补 Meson `--vsenv`，共享构建后以 `dumpbin /dependents` 拒绝 dav1d DLL。原因：`system-deps` 会覆盖内部库的静态标记，仅构建静态库不等于最终静态链接；MinGW 对象不得与 MSVC 目标混链。边界：构建机必须提供 Meson、Ninja、NASM、pkg-config 与 MSVC 工具；缺工具或审计失败即停。
- **许可核验**：正式发布在构建前执行 `check_licenses.py`，缺失或过期即停；更新只经 `--write` 原子生成。原因：生产依赖与原生源文本必须随锁文件同步。边界：开发依赖不进入随包清单；上游包缺失文本时，registry 与 Git 来源均只按精确名称和版本使用仓内快照。
- **禁名门禁**：本目录所有脚本与 iss 内的产品名只允许 `slTerminal` / `slterm`；提交前跑 `python scripts/check_brand_regress.py staged`。
- **PowerShell 7**：本目录全部 `.ps1` 首行声明 `#Requires -Version 7`；5.1 下不保证解析语义，报错应明确指向版本而非晦涩语法错误。
- **文档策略门禁**：新增/修改脚本不得在注释中引用过程编号、文档名或行号；提交前跑 `python scripts/check_doc_policy.py staged`。
- **门禁白名单**：条目 = 路径 + 命中内容/次数 + 理由；脚本自测断言每条白名单当前仍命中，失配即 `allowlist-stale`；次数型白名单只减不增。原因：白名单自身会腐化，必须把失效条目变成红。边界：不使用目录级通配或带期限豁免；确需目录边界时写成显式平台路径常量并逐文件说明。
- **聚合入口覆盖**：`check_all.py` 必须登记本目录全部 `check_*.py`；自测核对集合相等，新增门禁脚本未登记即失败。
- **文件图标生成**：`assets/file-icons` 与 `assets/file-icons-index.json` 由 `generate_file_icons.py --source --assets-dir --index-out` 从固定上游 commit 的 vscode-icons 生成；脚本合并 manifest 与 languages 的 knownFilenames／knownExtensions 规则并输出排序表，`slterm_app` 构建期再渲染为内嵌 Rust 表。原因：手改映射或资产会与上游及打包许可漂移。边界：生成物禁止手改；升级上游须同步许可证、第三方声明与打包输入。

## 验收与测试

- 钉测试（安装器参数化/清单/新鲜度/体积预算）由 `release.ps1` 自动执行；单跑入口 `scripts/tests/package-release.tests.ps1`。
- 架构门禁：`python scripts/check_architecture.py [--base <commit>]`；CI 对 PR/push 传入变更基线，拒绝新增或增长债务。禁名门禁：`python scripts/check_brand_regress.py staged`；文档策略：`python scripts/check_doc_policy.py full`；文档一致性：`python scripts/check_doc_consistency.py full`；测试登记：`python scripts/check_test_registry.py full`；代码红线：`python scripts/check_code_policy.py full`；许可：`python scripts/check_licenses.py`；随包运行时：`python scripts/check_bundled_runtime.py`。
- 脚本门禁自测：`python -m unittest discover -s scripts/tests -p "test_*.py"`；本地聚合：`python scripts/check_all.py`。
- 发布链、体积预算与合规细节见 `.claude/docs/release/packaging.md`。

## 操作

- 共享构建入口 `build-windows-product.ps1 -LibraryOnly` 供其余脚本复用；新增构建输入必须登记 `SourceRoots`。
- 发布前按 `scripts/release-checklist.md` 逐项人工核验；命令成功不等于发布核验完成。
- 完整命令矩阵见 `.claude/docs/operations/commands.md`。
