# 脚本族：构建、打包与门禁

> 本地发布链、门禁与工具箱脚本；所有脚本要求 PowerShell 7。

## 决策与红线

- **单入口发布**：正式发布只走 `release.ps1`（许可核验 → 共享构建 → 安装器 → 便携 zip → 钉测试（存在时）→ `verify-release`），逐失败即停；手工分步仅用于定位。
- **发布构建纪律**：正式路径禁止 `-SkipBuild` / `-AllowStale`；两者只允许出现在脚本自测与发布彩排，且必须在命令中显式出现。发布包必须来自全新构建。
- **清单即合同**：包内文件集唯一真值源 = `build-windows-product.ps1` 的 `$script:PackageEntries`；`package-release.ps1` 的 staging/zip 全等校验与 `installer.iss` 的 `[Files]` 必须与它同步，多一件少一件都红。目录条目只允许登记在 `$script:PackageDirectories`，展开后仍必须与安装器/便携 staging 全等。
- **新鲜度判据**：`SourceRoots` 内 `.rs`/`.toml` 与根 `Cargo.lock` 以路径+内容摘要判定；共享构建前取摘要、成功后写 `.build-stamp`，打包重算比对。缺构建戳的旧目录回退源码/二进制 mtime。新增成员或构建输入必须登记 `SourceRoots`；不得退回纯 mtime 主判据。图标母版、生成 ICO、资源脚本、图标目录与 CLI SVG 同样登记，资产变更必须触发重建与打包校验。
- **应用图标合同**：`scripts/generate-app-icon.py` 从 `assets/app-icon.png` 生成七帧 PNG 压缩 ICO（16/24/32/48/64/128/256），`--check` 校验尺寸、顺序、PNG 魔数、RGBA 与母版降采样像素哈希；`build-windows-product.ps1` 的 `Assert-AppIcon` 与 `verify-release.ps1` 共用同一合同。原因：exe 资源、窗口图标、安装器与快捷方式必须同源且可复现。边界：脚本只改 `assets/app-icon.ico`，不重新设计母版；生成与校验依赖 Python 与 Pillow（`conda` 的 `claude` 环境），发布机需具备；真实 16px 可辨性与任务栏呈现由构建产物人工验收。
- **版本零硬编码**：版本缺省回读 `slterm_app/Cargo.toml`；`installer.iss` 的所有版本/布局参数经 ISCC `/D` 注入。产物命名合同：`slTerminal-v<version>-windows-x64-setup.exe` / `slTerminal-v<version>-windows-x64.zip`，`verify-release.ps1` 生成 `SHA256SUMS`。
- **isl pin**：`ChineseSimplified.isl` 固定上游提交 + SHA256；缺失或哈希不符才下载，下载后仍不符则拒绝构建。
- **GUID 永不变更**：`installer.iss` 的生产 AppId 与夹具 GUID 一经钉死即成为续装/升级/卸载标识；夹具模式必须与生产 AppId、AppName、输出名、注册表键隔离。
- **凭据红线**：脚本、iss、夹具中禁止出现任何真实 token/key；测试与文档只允许假值占位符。
- **原生静态链接**：`.cargo/config.toml` 强制 dav1d 内部构建与 static 链接；`vendor/dav1d-sys` 仅补 Meson `--vsenv`，共享构建后以 `dumpbin /dependents` 拒绝 dav1d DLL。原因：`system-deps` 会覆盖内部库的静态标记，仅构建静态库不等于最终静态链接；MinGW 对象不得与 MSVC 目标混链。边界：构建机必须提供 Meson、Ninja、NASM、pkg-config 与 MSVC 工具；缺工具或审计失败即停。
- **许可核验**：正式发布在构建前执行 `check_licenses.py`，缺失或过期即停；更新只经 `--write` 原子生成。原因：生产依赖与原生源文本必须随锁文件同步。边界：开发依赖不进入随包清单；上游包缺失文本时，registry 与 Git 来源均只按精确名称和版本使用仓内快照。
- **禁名门禁**：本目录所有脚本与 iss 内的产品名只允许 `slTerminal` / `slterm`；提交前跑 `python scripts/check_brand_regress.py staged`。
- **PowerShell 7**：本目录全部 `.ps1` 首行声明 `#Requires -Version 7`；5.1 下不保证解析语义，报错应明确指向版本而非晦涩语法错误。
- **文档策略门禁**：新增/修改脚本不得在注释中引用过程编号、文档名或行号；提交前跑 `python scripts/check_doc_policy.py staged`。

## 验收与测试

- 钉测试（安装器参数化/清单/新鲜度/体积预算）归测试层脚本族，存在时由 `release.ps1` 自动执行；单跑入口 `scripts/tests/package-release.tests.ps1`。
- 架构门禁：`python scripts/check_architecture.py [--base <commit>]`；CI 对 PR/push 传入变更基线，拒绝新增或增长债务。禁名门禁：`python scripts/check_brand_regress.py staged`；文档策略：`python scripts/check_doc_policy.py full`；许可：`python scripts/check_licenses.py`；随包运行时：`python scripts/check_bundled_runtime.py`。
- 脚本门禁自测：`python -m unittest discover -s scripts/tests -p "test_*.py"`。
- 发布链、体积预算与合规细节见 `.claude/docs/release/packaging.md`。

## 操作

- `build-windows-product.ps1`：共享显式构建（`CARGO_TARGET_DIR` 隔离）+ 清单表 + 新鲜度函数；`-LibraryOnly` 供其余脚本复用。
- `build-installer.ps1`：新鲜度/版本回读/isl pin/ISCC 探测 → setup.exe。
- `package-release.ps1`：staging 全等校验 + 安全清理边界 + 原子替换 → zip。
- `installer.iss`：全参数化安装器定义。
- `verify-release.ps1`：资产名集合 + 1 MiB 下限 + PE 魔数 + SHA256SUMS，并先执行 ICO 合同校验。
- `generate-app-icon.py`：从 PNG 母版生成 ICO（`--check` 只校验不写盘）。
- `release.ps1`：薄编排入口。
- `release-checklist.md`：人工核验清单；命令成功不等于发布核验完成。
