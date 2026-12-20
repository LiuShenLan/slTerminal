# 自动化测试豁免与条件跳过

> 不可自动化测试面的单表真值源；未登记豁免违反测试覆盖纪律。

## 决策与红线

- **登记先行**：本表是豁免的唯一真值源；不可自动化部分必须先登记根因与兜底层级，禁止未登记豁免。原因：豁免是覆盖缺口的显式债务，不是默认路径。边界：能自动化的部分不得以「难测」为由登记豁免；覆盖判定见 `.claude/docs/testing/strategy.md`。
- **判据**：只有真实不可自动化边界才可保留——操作系统/GPU/桌面会话/凭据库/安装器/真实网络/真实设备/物理输入，且兜底测试或人工验收仍存在。原因：区分真实边界与测试偷懒。边界：旧载体、已修复问题、重复纪律说明一律删除，不占豁免额度。
- **复审结论口径**：保留 = 边界成立且兜底有效；改写 = 边界成立但引用或描述需更新；上报 = 兜底只有人工目测或无法确认覆盖真实存在，等待裁决；删除 = 不再成立或不应登记。
- **来源锚点**：用归属模块路径或登记日期替代历史短标识；不复用过程编号。

## 既定豁免清单

| 项目 | 归属模块 | 豁免原因（根因） | 当前兜底层级 | 复审结论/登记锚点 |
|---|---|---|---|---|
| `EventLoop` 读/写 I/O 编排残余分支（输入通道投递失败、子进程退出事件、DA1/DSR 代答注入、跨块查询残片扣留、EOF 冲刷、读/写错误） | `slterm_terminal/src/event_loop/mod.rs` | 依赖 Mutex/Channel/系统调用与真实管道，无法纯函数化；决策点已抽为纯函数 | 单元层 `event_loop` 纯函数全分支用例（含 EOF 残片冲刷）+ `pty_integration_tests` 真实 ConPTY 往返/DA1 身份/句柄回收 | 保留 |
| PTY 收尾的 `ClosePseudoConsole` 阻塞路径（`Pty::drop` → `TerminateProcess` → `conout.drain_detached` → backend close） | `slterm_terminal/src/tty/windows` | `ClosePseudoConsole` 等待 conhost 冲刷剩余输出，阻塞不可在单元层构造；收尾顺序错误会留下孤儿进程/线程 | `drain_detached` + `conpty_spawn_write_read_resize_close_full_chain`/`bundled_conpty_resources_return_after_close_and_failed_spawn` + 句柄计数断言 + 实机人工验收（杀会话后应用无挂起） | 保留 |
| ConPTY spawn 纯 Win32 组合（`UpdateProcThreadAttribute(PSEUDOCONSOLE)` → `CreateProcessW` → Job Object 指派） | `slterm_terminal/src/tty/windows` | Win32 API 组合，参数错误无单测定位价值；可纯化部分已抽出补测 | `pty_integration_tests`（全链/显式命令绕过白名单/捆绑资源归还）+ Windows runner | 保留 |
| `slterm_app::run()` 启动链胶水（CLI 解析/同 exe 分流、panic 钩、console 准备、日志初始化、`run_shell`） | `slterm_app/src/lib.rs` | 完整进程入口与真实窗口事件循环不可在单元层启动；子命令人格直接 `process::exit` | `windows_console_startup` 集成 target + 独立实例锁单元用例 + AppRoot 虚拟窗口挂载与绘制用例；各副作用由单元层用例锁死 | 保留 |
| 启动维护诊断窗的真实桌面交互与重试后重启动 | `slterm_app/src/app_shell/startup_diagnostics.rs` | 真实 GPU 呈现、OS 窗口点击与故障修复后的完整进程重入不能在虚拟窗口代表；测试进程不操作用户真实数据根 | 虚拟窗口覆盖脱敏双语文案、重试／退出回执、原始 cwd 重试循环、最小初始化红线与开窗失败 quit；构建产物在临时双数据根人工核验诊断展示、重试与退出 | 保留；2026-11-09 登记 |
| `main.rs` 的 `fn main` 胶水 | `slterm_app/src/main.rs` | 结构性零覆盖：仅委托 `slterm::run()`，单元层无法启动完整 GUI 进程 | 同 `run()`；`windows_console_startup` + 构建产物启动实测 | 保留 |
| GPUI GPU 渲染与真实鼠标跟踪/滚轮视觉（真实合成器、物理滚轮 delta、全屏 TUI mouse tracking 上屏） | `slterm_app/src/gpui_terminal` | 虚拟窗口不跑真实 GPU 合成，物理设备事件不可注入；编码与滚动行为已可纯函数化 | 单元层 `mouse_protocol` 编码用例 + `wheel_scroll_lines`/`selection_scroll_lines` 用例 + `formula_source_paint_keeps_plain_grid_text_and_pointer_mapping` 绘制冒烟 + 构建产物人工验收（全屏 TUI 滚轮、鼠标跟踪、选区与复制） | 保留 |
| 非默认 flags 矩阵（尤其 0x8）真实滚轮行为 | `slterm_terminal/src/tty/windows` | 自动化不可守卫：0x8 滚轮失效仅真实 claude 场景复现（最小复现实验失败、阻断条件仅 pwsh→claude 进程树 + kitty 协议），矩阵位翻转假阴性 | 默认矩阵零漂移由单元层 `conpty_flags_default_matrix_matches_legacy_tristate` 锁死；任何 0x8 启用/默认翻转须真实 claude 全屏 TUI 滚轮 + Win10 build 阈值核对人工实测，无实测记录禁合入 | 保留 |
| 真实 OS 级按键与修饰键 CHORD（Shift+Enter、Ctrl+Space 等） | `slterm_app/src/gpui_terminal/keymap` + `scripts/win32_input_matrix.ps1` | `PostMessage` 不改变真实键盘状态，CHORD 需前台 `SendInput` + 值守空闲机；虚拟窗口只收合成事件 | 脚本键矩阵逐字节比对（`win32_input_matrix.ps1` + 基线）覆盖普通键路径；CHORD 由构建产物人工验收（真实键盘组合） | 保留 |
| 会话容量上限拒绝与 bundled OpenConsole 提取/加载回退的残余 Win32 分支 | `slterm_terminal/src/tty/windows` | 清理段为 I/O + 平台 API 组合，不可纯函数化；上限判定已由用例锁死 | 单元层 `pty_capacity_*`/`conpty_prefers_complete_runtime_pair`/`conpty_does_not_mix_partial_runtime_with_legacy_pair`/`conpty_returns_none_without_complete_pair`/`ensure_extracted_writes_then_idempotent` + `pty_integration_tests`（`spawn_lock_serializes_capacity_check_and_reservation`/`bundled_conpty_resources_return_after_close_and_failed_spawn`） | 保留 |
| Win11/Win10 真实终端 conda 激活（profile 加载链路 + conda 钩子 + prompt 包装链） | `slterm_terminal/src/tty/windows/shell.rs` | 依赖真实 conda/miniforge 环境与交互会话，测试机无此环境 | 单元层 `pwsh_args_respect_user_profile` + 双系统 debug build 人工实测 | 保留 |
| 后台任务周期驱动循环（GPUI background executor 定时器、订阅生命周期、任务间节拍复用） | `slterm_app/src/background_tasks.rs` | 真实计时器与 executor 唤醒不可在单元层按真实时间断言；循环本体属编排胶水 | 单元层 `background_task_tests`（注册表/订阅归零/重入闸门/失败续跑/配置热更新/`once_task_runs_exactly_one_round_even_after_failure`/`on_demand_task_runs_only_when_explicitly_triggered`）+ 人工观察（运行中改配置） | 保留 |
| 加密备份的真实原生目标选择、真实数据根导出与重启维护期应用 | `slterm_app/src/encrypted_backup` + `app_shell/app_root/settings_backup.rs` | 原生文件选择器与真实启动维护期进程重入不能在虚拟窗口代表；真实数据根含用户现场，测试不得读写 | 虚拟窗口 `backup_export_rejects_short_passphrase_and_writes_archive`、`backup_restore_previews_and_stages_maintenance_request`、`backup_undo_lists_applied_point_and_stages_request`、`backup_restore_dirty_document_block_lists_files` 覆盖导出、预览、暂存、撤回与脏正文阻断；维护期 `maintenance_restore` 用例覆盖应用与回滚；构建产物在临时双数据根人工核验原生选择、导出与重启后应用 | 保留；2026-12-05 登记 |
| fs-notify 事件溢出/丢失与重扫补漏链 | `slterm_app/src/app_shell/fs_watch.rs` + 文件树 | notify 内部溢出与事件丢失无法从测试进程构造确定性复现；目录定时重扫已裁定不做 | 单元层 `fs_watch_tests`（树根/文件兴趣/共享父 watch/关闭停报）+ 构建产物人工验收（外部改文件后树与 gutter 刷新） | 保留 |
| Win10 捆绑 conhost（OpenConsole 1.24）握手差异（DA1 多发 + DSR 不发）与键事件输入（CPR 应答 = F3 毒键）的端到端行为 | `slterm_terminal/src/tty/windows` | 本机 Win11 inbox conhost 握手形态与输入解析均不同——差异只在 Win10 路径触发，自动化不可达 | 单元层纯函数全分支（`strip_conpty_startup`/`strip_da1_queries`/`strip_dsr_queries`/`split_trailing_query_prefix`/`apply_output_strip` 门控两值/`mirror_dsr_query`/`should_answer_dsr`/`inject_da1_response`/`inject_cpr_response`；门控 `conhost_input_corrupts_cpr` 边界锁定）+ `pty_integration_tests` DA1 身份/句柄回收 + Win10 实机人工验收点（新建终端无蜂鸣无 `[?1;2c` / 敲键不丢首字符 / 双击恢复无前缀污染 / claude 功能正常） | 保留 |
| 回收站真实落桶（`SHFileOperationW` 实际移入系统回收站） | `slterm_app/src/platform/file_operations.rs` | 真实调用会污染开发机/测试机用户回收站，且无法从测试进程断言系统落桶位置；不可重复 | `file_operations_tests` 锁死 `FOF_ALLOWUNDO`/静默位、双 NUL 编码、错误码与取消映射、缺失路径拒绝 + 构建产物人工验收（删文件后回收站可见） | 保留 |
| gutter 行标与编辑器内部滚动的像素级对齐 | `slterm_app/src/app_shell/text_view/editor` | 行标同屏位置依赖组件库内部布局，虚拟窗口只能断言元素存在与矩形非零，不能断言与文本行像素级重合 | 单元层 `git_mark_styles_consume_the_editor_tokens` 锁死行标样式 token；实际对齐由构建产物人工目测 | 保留；2026-12-20 复审 |
| 双栏 diff 的像素级行对齐与同步滚动视觉 | `slterm_app/src/app_shell/app_root/diff.rs` + `text_view` | 两栏由组件库布局驱动，hunk 导航只保证滚动偏移写入，像素级行对位不可在虚拟窗口断言 | 单元层 `diff_change_navigation_cycles_through_latest_diff` 锁死 hunk 定位与共享文档只读合同；实际对位由构建产物人工目测 | 保留 |
| 整窗关闭的真实 OS 手势（Alt+F4/系统菜单关闭） | `slterm_app/src/app_shell` | 虚拟窗口无 OS 级关窗注入通道；OS 手势到窗口回调的一段不可自动化 | `remove_window_releases_focused_input_handler` + AppRoot 虚拟窗口挂载与绘制用例；真实 Alt+F4 由构建产物人工验收 | 保留 |
| 最终退出提交失败的原生重试／知情放弃确认框 | `slterm_app/src/platform/close_dialog.rs` | 真实 `MessageBoxW` 依赖桌面会话与用户选择，测试进程不能注入按钮点击；测试构建不调用该入口 | `message_box_failure_is_not_explicit_abandon` 锁定 0／未知返回值不误判放弃；`dialog_failure_is_not_abandoned_and_owner_reaches_dialog` 覆盖 owner 传递与失败上抛；既有最终提交用例覆盖重试、放弃及 `clean_shutdown`；构建产物人工核验提示文案、按钮选择及主窗 owner 模态（主窗不可抢焦遮挡） | 保留；2026-11-09 修订 |
| 真实 DeepSeek／Kimi 套餐端点查询与凭据显示 | `slterm_app/src/plan_balance` + 设置套餐余量页 | 真实账号凭据只存 Windows 凭据管理器且需出网；自动化测试不得读取真实凭据或访问外部服务，端点返回形态也会随时间变化 | 罐装响应解析用例 + 回环客户端用例锁死端点、请求头与预算；注入凭据存储、查询端与时钟覆盖保存后立即查询、手动冷却、冻结／过期／错误展示与浮层交互；构建产物以真实凭据人工核验 DeepSeek／Kimi 查询、金额／窗口／重置时间／最后成功展示与无项目浮层对话框 | 保留；2026-12-01 登记 |
| 真实系统 toast 投递与 AUMID 注册（WinRT `Show` 跨进程 RPC + `HKCU\Software\Classes\AppUserModelId` 写） | `slterm_app/src/platform/notifications.rs` | 真实投递会污染开发机通知中心、依赖桌面会话与通知开关；系统抑制/AUMID 生效不可从测试进程断言；测试构建短路真实投递 | 漏斗策略单元层全量（前台门控/闪烁先行/全局与 pane 节流/失败 episode/160 截断/时长 XML 映射，`notification_tests`）+ `slterm notify-test` 诊断命令构建产物实跑 + 人工 smoke（通知中心可见 banner 且点击回窗） | 保留 |
| 真实任务栏进度投递（`ITaskbarList3::SetProgressState`/`SetProgressValue` 的 COM 调用与视觉呈现） | `slterm_app/src/taskbar.rs` | 真实调用依赖 Explorer 任务栏与桌面会话，条状视觉不可从测试进程断言；虚拟窗口无原生 HWND，任务栏是纯装饰面 | 映射/状态机单元层全量（`taskbar_flags_and_percentages_match_the_five_states` + 焦点路由/清除路径/跨 pane 隔离；测试构建 `apply` 只记录调用序列不触 COM）+ 构建产物人工 smoke（OSC 9;4 时任务栏出现对应条，agent 退出后消失） | 保留 |
| 真实托盘交互（`Shell_NotifyIconW` 图标挂载/右键 `TrackPopupMenu` 点击/左键点击/通知区图标呈现与橙点视觉） | `slterm_app/src/tray.rs` | 依赖 Explorer 通知区、真实鼠标点击与桌面会话；托盘是进程级外部状态不可重复；测试构建显式不启动托盘线程 | 菜单构建/命令 id 映射/1 Hz 去抖/attention 聚合/命令动作映射/橙点像素单元层全量（`native_menu_encodes_agent_snapshot_and_commands_without_a_thread` 等，不开线程）+ AppRoot 壳事件泵分发用例（`shell_event_pump_dispatches_queued_events_to_app_root`，不含 TrayQuit 退出语义）+ 构建产物人工 smoke（图标出现、右键 agent 直达与「显示」回窗、「退出」删图标且退出） | 保留 |
| 真实窗口还原/前置（`IsIconic`/`SW_RESTORE`/`SetForegroundWindow` 对真实 HWND 的调用与视觉前台化） | `slterm_app/src/windowing.rs` | 依赖真实桌面会话与窗口管理器（前台锁定/焦点窃取策略），虚拟窗口无原生 HWND | 还原顺序单元层 `minimized_window_restores_before_foregrounding` + 单一实现点门禁 `win32_focus_calls_only_live_in_the_facade` + AppRoot 通知回窗用例（`notification_focus_activates_the_owning_project_and_panel`）+ 构建产物人工 smoke（最小化后托盘/通知点击还原并前置） | 保留 |
| 托盘线程 `CreateWindowExW` 失败注入与重试 | `slterm_app/src/tray.rs` | 原生窗口创建失败无注入通道（依赖系统资源/桌面会话状态） | 闸门复位语义在失败分支就地实现；重试节拍由 1 Hz 快照投递覆盖（`enabling_the_tray_reposts_mount_requests_until_mounted`/`mount_action_retries_add_while_the_icon_is_not_mounted`） | 保留；上报待决（是否需要注入通道） |
| config_guard 后台线程真实自愈与 watcher | `slterm_app/src/ai_hook/local` | 自愈会改写真实 CLI 配置并依赖文件系统 watcher，虚拟窗口无法注入真实 home 与跨进程配置变化 | 生产挂接点固定在 `run_shell_once`，守卫随 `application.run` 生命周期持有并在 Drop join；失败类别经 `AiHookAlert` 壳事件回到前台提示，文案映射由 `ai_hook_alert_uses_display_name_and_no_synthetic_command` 覆盖；自愈/冷却纯逻辑由 `config_guard_tests` 与 `ai_hook/local/settings.rs` 覆盖；真实安装与外部改写经构建产物人工验收 | 保留 |
| 真实 setup.exe 覆盖安装与 helper 提权链（PowerShell helper 启动/安装目录写/等待应用退出/Inno 静默安装/版本回读/失败回滚重启） | `slterm_app/src/update_download/handoff` + `scripts/release.ps1` | 依赖安装器管理的真实安装目录、真实 setup.exe 与进程重启；单元层执行会覆盖开发机安装并打断测试进程；helper 是独立 PowerShell 子进程，其 Win32 文件锁/进程身份/提权语义无法在测试进程内对偶 | handoff 文件机单元层（`handoff_file_machine_commits_and_cancels_without_installation_authority`/`orphan_and_prepared_transactions_are_cancelled_on_recovery`/`installation_guard_lock_reports_an_in_progress_transaction`/`pending_update_reservation_is_not_consumed_at_startup`）+ `fake_release_server_full_chain_rehearsal_is_green` + `update-test-source` 隔离彩排通道 + 构建产物人工验收（真实 setup.exe 安装、版本回读、工作区恢复、失败回滚重启） | 保留 |
| 真实用户 Startup 文件夹 `.lnk` 写入/删除（`SHGetKnownFolderPath(FOLDERID_Startup)` 定位后落盘） | `slterm_app/src/platform/startup.rs` | 真实写入会污染开发机开机启动项且不可重复；测试构建显式短路真实 Startup 路径 | COM 写读 round-trip 单元层（tempdir 假 Startup 目录，`IShellLinkW`/`IPersistFile` 逐字段保真）+ 关闭幂等删除单元层 + Startup 已知文件夹路径解析单元层 + 静默两条件真值表单元层 + 构建产物人工 smoke（Startup 出现 `slTerminal.lnk`，关闭后删除） | 保留 |
| 应用图标视觉质量（母版构图/16px 降采样可辨性/ico 嵌入正确性） | `assets/app-icon.png`/`assets/app-icon.ico` | 纯资源替换无可自动化代码逻辑；视觉呈现依赖人眼判定 | `generate-app-icon.py --check` 验证七帧尺寸/顺序/PNG/RGBA/母版像素哈希可复现，发布链 `Assert-AppIcon` 与构建产物资源 ID 1 探测验证嵌入；构建产物人工检查清单（exe 图标属性/任务栏/Alt-Tab、安装器快捷方式图标、Toast 同母版目测） | 保留；2026-11-30 复审 |
| Markdown 数学公式渲染的像素级观感（字形/字号缩放/裁剪边/暗色对比） | `slterm_app/src/math` + `slterm_app/src/app_shell/file_editor` | 公式布局可单元层断言，最终字形光栅与阅读列合成由 GPUI 文本管线在真实 DPI 下完成，虚拟窗口不能代表观感 | 单元层 `maintained_math_documents_generate_math_pixels`/`corpus_rendering_matches_the_upstream_baseline` + 构建产物人工目测（行内/块公式、宽公式缩放、暗色协调） | 保留 |
| socket 配置与 accept 系统调用失败（`set_nonblocking`、`set_read_timeout`、`set_write_timeout`、accept 致命错误） | `slterm_app/src/single_instance/server.rs` | 依赖真实 OS 句柄与资源故障，仓内无确定性失败注入通道 | 配置失败立即返回错误并关闭连接；accept 错误记录后继续服务由真实 loopback 用例覆盖，请求 deadline、连接上限、活跃连接关闭与 worker 全量回收自动化兜底；资源耗尽场景由构建产物人工核验 | 保留 |
| 文件符号链接替换端点记录的端到端撤销场景 | `slterm_app/src/single_instance/discovery.rs` + `slterm_app/src/atomic_file.rs` | 当前测试令牌不含 `SeCreateSymbolicLinkPrivilege`；`symlink_file` 实测返回 `ERROR_PRIVILEGE_NOT_HELD`(1314)，非提权 runner 无法创建文件符号链接 | `removal_rejects_final_reparse_point_instead_of_following_target` 使用无需特权的真实 NTFS junction 验证最终组件按 reparse 点自身打开并保留目标内容；普通文件身份、内容及并发读写撤销由单元层全覆盖；具特权 Windows runner 人工复核文件符号链接场景 | 保留；2026-11-02 登记 |
| 恢复点 DPAPI 跨用户账户解密拒绝 | `slterm_app/src/platform/dpapi.rs` | 跨账户解密需以另一 Windows 账户登录并持有其密文，测试进程无法切换账户；同一账户内的往返与篡改已可真实自动化 | `dpapi_current_user_round_trip_and_tamper_rejection` 真实 DPAPI 往返、密文不含明文、篡改与非法包拒绝 + 恢复点撤回测试的密文篡改零写入断言；构建产物人工核验（复制恢复点到另一账户后解密失败） | 保留；2026-11-25 登记 |
| 另存为的原生 `IFileSaveDialog::Show` 交互（STA COM 模态窗口、用户选择路径与取消） | `slterm_app/src/platform/save_dialog.rs` | 依赖真实桌面会话与用户交互，虚拟窗口无法注入文件对话框按钮；测试进程不得弹出真实保存框 | `cancel_is_not_an_error` 锁死取消 HRESULT 映射；`fake_picker_returns_configured_target_without_a_dialog` 与 AppRoot `save_as_writes_selected_target_and_rebinds`／`save_as_rejects_target_owned_by_open_document` 经 `FakeWindowsIntegration` 注入目标，覆盖另存为写盘、重绑与占用拒绝；构建产物人工核验对话框 owner、覆盖提示与取消 | 保留；2026-11-27 登记 |
| 自绘标题栏的原生拖动、双击最大化、贴靠、最大化悬停布局与系统菜单 | `slterm_app/src/app_shell/app_root/titlebar.rs` + `slterm_app/src/platform/window_menu.rs` | 依赖真实 Windows NC 命中与桌面菜单循环，虚拟窗口只能验证控件与命令接线 | `titlebar_renders_project_title_and_window_controls`、`titlebar_buttons_dispatch_window_commands`、`titlebar_right_click_requests_system_menu`、`diagnostic_window_renders_a_title_bar` 锁定标题/控件/命令/诊断窗；构建产物人工验收拖动、双击最大化、贴靠与右键菜单 | 保留；2026-11-29 登记 |
| 真实窗口图标呈现（任务栏、Alt-Tab 与高 DPI 的实际视觉效果） | `slterm_app/src/platform/window_icon.rs` + `slterm_app/src/app_shell/windowing.rs` | 桌面合成器是否采纳图标不可从测试进程断言；图标绘制质量属人眼判定 | `apply_sets_big_and_small_icons_on_a_native_window` 用真实原生窗口与 `WM_GETICON` 验证大/小图标句柄；`window_icon_uses_the_target_window_handle` 与 `diagnostic_window_applies_the_icon_through_the_platform_port` 锁定主窗/诊断窗端口；`generate-app-icon.py --check` 校验七帧与母版像素哈希；人工验收任务栏、Alt-Tab 与 16px 可辨性 | 保留；2026-11-30 复审 |
| 退出卸载对真实 CLI 配置的改写与 statusLine 原命令还原 | `slterm_app/src/ai_hook/exit.rs` + `slterm_app/src/ai_hook/local/settings.rs` | 真实 Claude／Codex 等配置位于用户 home，测试进程不得改写；真实 `ConfigGuard` 线程、文件锁竞争与外部 watcher 时序依赖真实 home，无法在隔离数据根内代表 | 单元层覆盖报告分类文案、预算耗尽与锁竞争报告、停用 agent 对账、Journal 残留检测、statusline 清理失败/残留、移除自有条目并保留用户配置；正常/强制/紧急退出的调用与不调用由 AppRoot 虚拟窗口用例锁定；构建产物人工对比真实配置关闭前后内容与 statusLine 还原 | 保留；2026-12-02 登记 |
| 侧栏真实鼠标拖拽手感（4 逻辑像素阈值、槽边界命中、插入线与「将收起」提示、拖出窗口取消） | `slterm_app/src/app_shell/app_root/sidebar.rs` + `slterm_app/src/app_shell/app_root/tests/sidebar.rs` | 物理指针轨迹与真实窗口命中区不可由虚拟窗口代表；纯落点计算已可自动化 | `app_shell::app_root::tests::sidebar` 覆盖同槽/跨槽锚点、`effective_ratio` 槽边界、无效落点与手势清理；真实拖拽手感由构建产物人工验收 | 保留；2026-11-29 登记 |
| Diff 真实长文件拖动观感与 IntelliJ 暗色对照 | `slterm_app/src/app_shell/app_root/diff.rs` | 物理指针拖动与像素级观感依赖真实窗口与 GPU；虚拟窗口只能验证比例、命中区与绘制提交 | diff 定向用例覆盖默认 50/50、拖动预览/提交/双击复位/键盘/持久化、窄面板最小宽度、视觉行对齐与折叠、三层背景真实 quad；构建产物人工对照 IntelliJ 与真实长文件拖动 | 保留；2026-12-01 登记 |
| 真实关闭时序（标题栏 ✕、Alt+F4、托盘退出、系统会话结束在失败事实/在途文档下的可见进度与重试） | `slterm_app/src/app_shell/app_root/application_close.rs` + `slterm_app/src/app_shell/app_root/close_failure.rs` | 真实消息泵、托盘菜单与关机时序不可在测试进程稳定复现；事务失败注入无法覆盖全部桌面时序 | AppRoot 虚拟窗口覆盖结构化结果、进度遮罩、决定面、重试、强制/紧急退出与设置「未完成操作」；真实四入口一致性由构建产物人工验收 | 保留；2026-11-29 登记 |
| 文件符号链接（`mklink` 默认形态）与目录符号链接（`mklink /D`）的创建、显示与目标读写 | `slterm_app/src/app_shell/app_root/explorer` + `slterm_app/src/platform/file_operations.rs` | 当前测试令牌不含 `SeCreateSymbolicLinkPrivilege`，非提权 runner 无法创建文件符号链接；目录 junction 可用于真实覆盖同族解析与授权路径 | 目录链接由真实 NTFS junction 覆盖枚举、展开、循环、读写与复制；文件链接的类型分类与打开分支由 `LinkFile` 模型用例和共享条目解析覆盖；具特权 Windows runner 人工复核实文件／目录符号链接的显示、打开与保存；非名称代理类 reparse 点不按链接授权由源码分支与 junction 回归覆盖 | 保留；2026-12-04 登记 |
| 用户本机全局 CLAUDE.md 的真实 Markdown 阅读、拖选与复制 | `slterm_app/src/app_shell/markdown` | 该文件含用户个人内容，不得作为仓库夹具；真实文件路径与内容不可提交 | 合成 CJK／嵌套列表／引用／表格／重复短语夹具覆盖投影范围、选区与复制；代码块多 run、revision 切换与非法范围回退均有虚拟窗口用例；构建产物以用户本机文件人工验收打开不 panic、不冻结、拖选复制一致 | 保留；2026-12-04 登记 |
| 侧栏 hover／焦点／选中的最终视觉观感与右键菜单像素位置 | `slterm_app/src/app_shell/app_root/explorer` + `slterm_app/src/app_shell/app_root/nav_render.rs` | 虚拟窗口可断言几何锚点与状态存在，真实悬停渲染、焦点环浓淡与主题合成观感依赖 GPU 与桌面会话 | `explorer_menu_anchors_at_pointer_and_avoids_clip`、`explorer_keyboard_navigation_moves_selection_and_expands`、`nav_keyboard_navigation_spans_projects_and_agents` 锁定菜单锚点、外部收起与键盘焦点移动；构建产物人工目测 hover、焦点与菜单呈现 | 保留；2026-12-04 登记 |
| 真实 OS 鼠标光标形状（I-beam／pointer／grab／grabbing）与菜单阴影、多显示器边缘避让 | `slterm_app/src/app_shell/text_view/interaction.rs` + `slterm_app/src/app_shell/app_root/sidebar_menu.rs` + `sidebar.rs` | GPUI 测试平台不公开读取 active cursor；阴影与边缘吸附的最终合成依赖真实 GPU 与桌面会话 | `text_surface_cursor_returns_ibeam_inside_and_arrow_outside`、`explorer_menu_anchors_at_pointer_and_avoids_clip` 等锁定光标解析、锚点与收合；构建产物人工确认文本、行与活动栏拖拽的光标形状及菜单观感 | 保留；2026-12-06 修订 |
| Agent 根与导航根状态约 30 秒低频复核的真实计时 | `slterm_app/src/app_shell/app_root/events.rs` + `agent_files_roots.rs` + `root_status.rs` | 按真实 30 秒等待会超出 UI 用例时限；节拍复用壳事件泵计数，计时器本身不可在虚拟窗口断言 | `agent_files_missing_root_is_auto_rediscovered_while_visible` 覆盖可见性闸门、目录出现后的登记与隐藏跳扫；`nav_root_status_recheck_is_runtime_projection` 覆盖根状态徽标出现/消失与快照不写回；构建产物人工观察约 30 秒内目录恢复后的自动复核 | 保留；2026-12-06 登记 |
| 资源管理器「显示并选中」的真实桌面交互 | `slterm_app/src/platform/windows_integration.rs` | 依赖 Explorer 进程与桌面会话，测试进程无法断言目标项实际被选中 | `FakeWindowsIntegration::take_revealed` 与 `nav.rs` 用例记录定位请求并覆盖成功/失败文案；真实桌面选中由构建产物人工验收 | 保留；2026-11-29 登记 |

## 渲染与系统观感的人工验收面

以下观感边界属于产品范围且已有实现；自动化只覆盖结构、几何与纯函数，最终观感按构建产物人工核验。专用无障碍能力不属于产品范围，不登记豁免。

| 项目 | 归属模块 | 豁免原因（根因） | 当前兜底层级 | 复审结论/登记锚点 |
|---|---|---|---|---|
| 真实输入法候选窗定位、组合态出字与焦点切换 | `slterm_app/src/gpui_terminal` | 依赖真实 IME 与桌面会话，虚拟窗口无法构造候选窗 | `unchanged_ime_commit_clears_composition_and_updates_selection`、`ime_geometry_uses_scrolled_visible_origin`、`ime_geometry_clamps_wide_grapheme_to_viewport_edges` 锁定组合态与几何 + 构建产物人工验收 | 保留；构建产物人工验收（2026-11-27 复审） |
| 系统关机/注销的原生会话结束投递与关机时序 | `slterm_app/CLAUDE.md`（退出链单点）、`slterm_app/src/platform/CLAUDE.md` | 依赖真实 Windows 会话结束，自动化测试无法发起注销/关机，虚拟窗口也不经过原生消息泵 | `only_query_end_session_is_deferred_to_the_close_chain`、`session_end_uses_the_same_close_chain_as_tray_quit` 锁定消息分类、壳事件与统一关闭链 + 构建产物人工执行注销验证 | 保留；构建产物人工验收（2026-11-27 复审） |
| 系统默认程序打开（浏览器、文件管理器、默认编辑器） | `slterm_app/src/platform/file_operations.rs`、`slterm_app/src/git/system_open.rs` | 依赖系统文件关联与真实桌面，测试进程无法断言实际程序 | `markdown_links_dispatch_anchors_system_handlers_and_dangerous_schemes`、`outside_markdown_link_click_grants_only_exact_session_read` 锁定分派与授权 + 构建产物人工验收 | 保留；构建产物人工验收（2026-11-27 复审） |
| CJK 换行、标题省略与字体渲染观感 | `slterm_app/src/app_shell/text_view`、`slterm_app/src/app_shell/file_editor` | 最终排版由 GPUI 文本管线在真实 DPI 下完成，虚拟窗口不能代表观感 | `reveal_line_targets_the_display_row_under_soft_wrap`、`layout_cache_reuses_lines_and_invalidates_text_and_theme` 锁定换行与布局缓存 + 构建产物人工目测 | 保留；构建产物人工验收（2026-11-27 复审） |
| 代码高亮与公式的视觉观感 | `slterm_app/src/math`、`slterm_app/src/app_shell/file_editor` | 语法 token 可单元层断言，最终字形与配色观感依赖真实渲染 | `every_registered_language_has_real_highlight_and_fold_queries`、`maintained_math_documents_generate_math_pixels` + 构建产物人工目测 | 保留；构建产物人工验收（2026-11-27 复审） |
| 超大文件滚动与虚拟化观感 | `slterm_app/src/app_shell/text_view`、`slterm_app/src/app_shell/app_root/diff.rs` | 依赖真实 GPU 合成与连续输入，虚拟窗口无法代表滚动流畅度 | `layout_cache_pruning_keeps_recent_lines_within_capacity` + 构建产物人工验收 | 保留；构建产物人工验收（2026-11-27 复审） |
| 原生托盘菜单与标题栏系统菜单跟随应用缩放 | `slterm_app/src/platform` | 原生菜单由操作系统按系统 DPI 绘制，应用内 rem 基准无法触达；属平台边界 | 应用内自绘菜单与页签尺寸比用例（`component_metrics_scale_with_the_ui_scale`）；构建产物在 100/150/200 人工核验原生菜单随系统 DPI、应用菜单随界面缩放 | 保留；2026-12-02 登记（平台边界） |
| gpui-kit 输入框内边距、工具提示圆角与滚动条粗细的像素比例 | `gpui-kit` fork（依赖层） | 组件内部绘制参数不暴露为可查询几何；虚拟窗口只能断言外层盒与尺寸比，不能断言内边距、圆角与粗细像素 | 页签栏与菜单项尺寸比用例（`component_metrics_scale_with_the_ui_scale`）+ fork 修订编译验证 + 构建产物人工目测输入框与工具提示 | 保留；2026-12-02 登记 |
| 选中态与键盘焦点态的实际配色差异 | `slterm_app/src/app_shell/app_root` | GPUI 测试 API 不暴露元素样式与颜色；虚拟窗口可断言选中结构（`commit-row-selected-*`）与键盘状态，不能断言背景/描边色值 | `commit_arrow_keys_move_selection`、`agent_files_keyboard_moves_selects_and_opens`、`agent_files_keyboard_rename_delete_and_menu` 锁定选中与键盘行为 + 构建产物人工目测 Agent Files 单选底色、Nav 焦点描边与活跃行区分 | 保留；2026-12-05 登记 |
| 按钮与标题栏 tooltip 的悬停呈现与文本 | `slterm_app/src/app_shell/app_root/tabs.rs`、`titlebar.rs` | tooltip 由 gpui-kit 在 hover 500 毫秒后延迟渲染，测试 API 不暴露 tooltip 内容或呈现状态 | `tab_bar_action_tooltips_are_typed` 锁定三类动作的 typed 文案；`duplicate_file_tabs_use_relative_paths_and_full_path_tooltips` 锁定页签覆盖层；构建产物人工悬停核验新建、完整列表、关闭与标题栏提示 | 保留；2026-12-05 登记 |

## 条件跳过用例

以下用例依赖环境能力，条件不满足时打印跳过并计「通过」；兜底覆盖必须仍然成立。

- **Windows 应用执行别名/ACL 写入**：
  - `slterm_terminal/src/tty/windows/shell.rs::allowlist_accepts_real_alias_when_present`
  - `slterm_app/src/atomic_file.rs::replacement_preserves_an_explicit_target_acl`
- **真实 Windows 凭据管理器**：未设 `SLTERM_TEST_CREDENTIAL_STORE=1` 时跳过；无凭据库的机器/服务账户会失败。
  - `secrets.rs::credential_three_operations_round_trip_through_windows_manager`：三原语往返 + 覆盖写 + 幂等删除。兜底 = 内存后端契约用例 + `SecretBytes` 类型边界/日志边界/借出白名单扫描 + 源码门禁（凭据后端仅门面可达）。
- **Windows 运行时准备测试的跨架构修复分支**：`scripts/tests/windows-runtime.tests.ps1` 未传 `-ArchivePath` 时显式打印 SKIP，只跳过“错误架构 DLL 被替换”一段；下载/哈希/复用/损坏归档拒绝仍执行。兜底 = `scripts/check_bundled_runtime.py` 固定随包 x64 二进制 SHA256 与 PE 架构，CI 常驻运行。
- **真实 ConPTY 的 PowerShell 观察用例**：本机无 `powershell.exe` 时打印跳过并计通过。
  - `pty_integration_tests.rs::conpty_alternate_screen_mode_round_trip`：真实备用屏序列；兜底 = `term::tests::alternate_screen_private_mode_round_trip_updates_term_mode` + cmd 真实 spawn 链。
  - `pty_integration_tests.rs::conpty_utf8_across_chunks_preserves_text`：真实多字节输出；兜底 = `term::tests::split_utf8_character_across_parser_advances_is_reassembled` 与 `scrollback_text_includes_history_and_visible_grid` 的解析器分块/宽字符用例。
- **默认 shell 探测链与 PowerShell 集成脚本**：本机无 `pwsh.exe`/`powershell.exe` 时默认链回退 cmd，OSC 集成注入不存在，打印跳过并计通过。
  - `pty_integration_tests.rs::default_shell_resolve_chain_osc_marks`：兜底 = 单元层 `resolve_shell_fallback_order`/`resolve_shell_returns_full_path` + `osc_cwd` 的 OSC 7/133 解析用例；具备 PowerShell 的机器执行本 target 真跑。
  - `pty_integration_tests.rs::pwsh_integration_script_osc_semantics`：兜底 = `pwsh_args_respect_user_profile` 与 `osc_cwd` 的 OSC 7/133 语义用例；脚本本体仅在具备 PowerShell 的机器真跑，无环境记为「不确定」。
  - `pty_integration_tests.rs::explicit_shell_path_emits_integration_osc_marks`：显式 shell 路径集成语义；兜底 = 单元层 `resolve_shell_explicit_pwsh_path_carries_integration_arguments`/`resolve_shell_explicit_powershell_path_carries_integration_arguments` 与 `app_shell::app_root::commands::launch_tests`；具备 PowerShell 的机器执行本 target 真跑，无环境记为「不确定」。
- **bundled PSReadLine 首输入**：本机无 PowerShell 时 `pty_integration_tests.rs::bundled_psreadline_first_input_is_not_polluted` 打印跳过；兜底 = `conpty_spawn_write_read_resize_close_full_chain` 等 bundled ConPTY 全链用例 + 输入编码单元用例；无环境时首输入覆盖记为「不确定」，不得虚构通过。

本地开发机（已开开发者模式）为真实覆盖来源；环境不满足时上述分支覆盖记为「不确定」，不得虚构通过。

## 验收与测试

- 新增/修改豁免行时，必须同步核验兜底用例名与路径仍存在；`python scripts/check_test_registry.py full` 核对条件跳过与真实跳过点双向一致。
- 本次复审已核验本次修改所引用的测试函数/模块/路径存在；历史悬空来源标识已清除，不再保留编号。
- 复审不补新测试；标注「上报待决」的条目由用户裁决是否补测或调整兜底。

## 操作

- 新豁免：在本表追加一行，写明归属模块、根因、兜底层级与结论。
- 豁免失效：删除整行；若豁免内容其实是通用纪律，移入 `.claude/docs/testing/strategy.md`。
- 复审：优先检查根因是否仍成立、兜底用例是否仍存在、是否已有新的自动化手段可以覆盖。
