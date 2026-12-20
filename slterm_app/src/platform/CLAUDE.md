# 平台适配

> application 侧的唯一平台边界：Windows 集成端口与各平台封装模块。

## 决策与红线

- **WindowsIntegration 端口**：application 经 `windows_integration::WindowsIntegration` 访问托盘、登录启动、目录选择与定位、窗口图标与任务栏进度；窗口几何与系统通知走各自平台封装模块。业务模块不得直接调用 Win32 或读取注册表。原因：平台能力必须可注入替身，测试才能覆盖外部启动项变化与托盘不可用。边界：新增 Windows 能力先加端口方法、真实实现与假实现，再接入业务服务；托盘线程装配（初始化回调与收尾）仍归壳启动链，不属业务访问。
- **窗口图标端口**：主窗口与启动诊断窗口创建后只经 `WindowsIntegration::set_window_icon` 设置大／小图标；真实实现从 exe 资源组 ID 1 用 `LoadImageW` 按 `SM_CXICON`／`SM_CXSMICON` 加载并发送 `WM_SETICON`，测试替身记录调用句柄。原因：GPUI 的 `WindowOptions.icon` 在 Windows 不生效，窗口图标必须走显式 Win32 路径且可注入验证。边界：`LoadImageW` 失败保持窗口可用的同时上抛错误；构建脚本让测试二进制同样链接资源，原生 `WM_GETICON` 用例验证真实设置路径，真实任务栏／Alt-Tab 呈现仍由构建产物人工验收。
- **静默驻留依赖托盘可用**：静默启动 = 登录自启标记 `--autostart` ∧ 设置两条件 ∧ 端口托盘真实可用（已启用 ∧ 托盘窗口已创建 ∧ 图标已挂载）；手工启动不携带该标记，启动路径先把托盘设置交给端口，静默分支在进入 GPUI 前有界等待真实挂载，超时必须回退可见窗口。原因：隐藏窗口没有恢复入口，只看线程启动请求会掩盖建窗或 `NIM_ADD` 失败。边界：手动再次启动仍走单实例移交；产品不提供关闭到托盘；1 Hz 快照节拍归 `app_root/CLAUDE.md`「托盘快照节拍」。
- **登录启动对账**：设置值只表达意图，`launch_at_login` 实际状态以 Startup 快捷方式内容为准；目标必须指向当前 exe 且参数保持 `--autostart`，外部改指向、改参数、删除、非文件对象或读取失败都不得伪造启用。设置页显示对账说明，读失败显示「实际状态未知」。原因：外部修改后设置值不再代表 Windows 启动项。边界：写入经同目录临时文件原子替换；写入失败只记录脱敏诊断，不改实际状态；真实目录读写由构建产物核验。
- **任务栏进度端口**：通知与终端进度只经 `WindowsIntegration::set_taskbar_progress` 投递，真实实现转 `taskbar::apply`（COM 失败静默），测试替身记录投递序列。原因：任务栏是进程级外部状态，application 不得直接调用 ITaskbarList3。边界：无原生 HWND 时静默跳过；优先级与去重归 `taskbar::TaskbarState`，端口只接收仲裁后的形态。
- **系统代理单点**：`system_proxy` 是 Windows `Internet Settings` 的唯一解析点；更新请求与终端子进程代理环境都消费同一投影，业务模块不得自行读注册表或拼代理 URL。socks 归一为 `socks5://`，`<local>` 例外不导出。原因：两套代理解析会对 SOCKS 端口说 HTTP 或产生规则漂移。边界：终端启动只消费 `local_environment` 在进程启动前预热并由后台 1 Hz 刷新的快照（内存合并、前台零注册表 I/O）；更新请求在后台请求开始时读取；注册表读取不得进入 GPUI 前台。
- **目录选择与定位端口**：根重定位与导航添加项目只经 `WindowsIntegration::pick_folder` 打开原生目录对话框；根定位只经 `reveal_in_explorer` 在后台打开文件管理器并选中。STA 初始化和取消／HRESULT 映射与另存为共用 `dialog_com`，错误不插值路径或用户输入。原因：目录选择与定位都是阻塞模态 I/O，业务层不得直触 COM、子进程或在前台调用。边界：真实桌面对话框与文件管理器由构建产物人工核验；测试用假端口配置返回目录、取消、定位记录或失败。
- **会话结束守卫**：主窗口创建后经 `SetWindowSubclass` 拦截 `WM_QUERYENDSESSION`，返回 FALSE 取消本次关机/注销，并向壳事件通道投递 `SessionEndRequested`，由 AppRoot 复用托盘退出的统一关闭链保存 Document、停止 PTY 与冲刷终局状态；保存完成进程正常退出后，用户需重新发起关机/注销。若关闭被用户取消（脏文档决定面），会话保持登录。原因：同步保存会阻塞窗口消息循环，直接在查询阶段等待会死锁；放行会话结束则按崩溃处理并有丢数据风险。边界：守卫只在原生主窗口安装一次，失败只记脱敏诊断；原生会话结束投递与关机时序不在自动化范围内，消息→壳事件→关闭链有自动化兜底。
- **标题栏系统菜单**：自绘标题栏右键只经 `window_menu::show_at_cursor` 调用 `GetSystemMenu`/`TrackPopupMenu`，命中命令以 `WM_SYSCOMMAND` 投回同一主窗；HWND 只取 `windowing::focus::published_hwnd`，不在壳内缓存句柄。原因：Win32 系统菜单是平台交互，不得在 GPUI 渲染层散落原生调用。边界：真实菜单点击、贴靠与最大化悬停布局由构建产物人工验收；虚拟窗口只验证右键请求接线。
- **平台封装例外边界**：Win32、注册表与凭据 API 调用只允许出现在 `slterm_app/src/platform/**`、`slterm_terminal/src/tty/windows/**` 与本层登记的封闭平台实现文件（`tray.rs` 托盘通知区、`taskbar.rs` ITaskbarList3、`windowing/focus.rs` 窗口聚焦、`atomic_file.rs` 原子替换与锁、`ai_hook/windows.rs` hook 命名管道、`gpui_terminal/keymap/win32.rs` 输入记录、`panic.rs` 启动期弹窗）；业务模块不得直接调用 Win32/COM/注册表/凭据 API，`#[cfg(windows)]` 只承载无 Win32 调用的元数据分支。原因：这些封闭文件各自独占单一 OS 资源布局或 `#[link]` 编译期边界，迁移会拆分既有不变量；集中 allowlist 让任何新增位置可见且可审计。边界：机械门禁 `scripts/check_code_policy.py` 扫描全部生产源码并校验 allowlist 条目仍真实命中，同时拒绝 UI 前缀直接调用注册表/托盘阻塞符号；新增 Win32 能力优先落 `platform/` 并加端口，确需例外必须在 allowlist 写明文件与理由并同步本节。
- **首帧呈现任务**：`startup::first_frame::present_then_show` 只在 GPUI 前台同步投递一帧后激活，任务不等待 I/O 且只持窗口句柄；这是不登记 `TaskService` 的 detach 接缝，句柄失效或窗口销毁时不发就绪。原因：首帧黑窗必须由同步绘制消除，回调链不拥有阻塞工作。边界：不得在该任务内新增 I/O、轮询或子进程等待。

- **目录复制原子提交**：目录复制在同父临时目录完整构建（含链接对象），最终以不替换目标的原语提交；构建或提交失败只清理临时树，不留下半成品根目标、不污染既有路径。原因：逐项写入目录无法在失败时回滚为不可观察状态。边界：源目录为 reparse 点时按链接对象复制，不递归目标内容。

## 验收与测试

- 端口与对账：`cargo test -p slterm --test lib_tests --features gpui-test-support platform::windows_integration -- --test-threads=1`。
- 假端口覆盖托盘不可用、启动项缺失／其他目标／不可读与写失败；真实托盘线程与快捷方式写入由构建产物 smoke 覆盖。
- 设置页对账与写入接线：`app_root::tests::settings_overlay`。

## 操作

- 新增平台能力：端口方法 → `SystemWindowsIntegration` → `FakeWindowsIntegration` → 业务消费点。
