# 侧栏与外壳修复：优化点处理记录

> 临时记录：原优化清单已全部处理；本文件保留每项的落点与验证锚点，供审阅。审阅结束后随 `docs/` 一并删除。

| 优化点 | 处理 | 验证 |
|---|---|---|
| 空态图标语义 | `sidebar_ui::empty_state` 改为按 `SideViewId` 复用活动栏描述符图标；导航自定义空态同样走该图标 | `empty_state_icons_match_activity_bar_descriptors`；既有各侧栏空态绘制用例 |
| 自定义主题 UI token 桥接 | `Settings` 保留完整 `ThemeUiColors`；`Theme::change` 后桥接背景、前景、次要文字、边框、accent、状态色、链接、侧栏与标题栏，accent token 保留组件弱化底色 | `custom_theme_ui_colors_reach_the_component_theme` |
| 语义色静态检查 | 改为扫描 `.opacity(` 前 120 字节内的 `accent`，覆盖换行与本地别名；范围外禁用态不误报 | `accent_opacity_scan_catches_aliases_and_multiline_calls`、`sidebar_renderers_use_semantic_color_accessors` |
| 侧栏拖拽自动化 | 插入线与「将收起」提示补稳定 selector，虚拟窗口覆盖同槽插入、跨槽收起与目标视图保持 | `side_button_drag_shows_insert_line_and_will_close_hint` |
| 关闭顺序直接测试 | 在真实失败事实用例中直接断言挂起退出、关闭进行中、失败事实的优先顺序 | `application_close_with_unfinished_facts_returns_typed_rejection_and_application_modal` |
| 关闭进度焦点语义 | 命令目录在进度期间本就统一返回 `Closing`；新增用例锁定该行为，失败决定面仍优先显示 | `command_directory_freezes_while_close_progress_is_visible`、`close_progress_blocks_interaction_but_yields_to_the_failure_modal` |
| 应用图标像素级复现 | 生成器暴露可注入路径的生成/校验函数；`--check` 重算母版 LANCZOS 降采样并比较每帧 RGBA 哈希 | `test_app_icon.py` 两用例；真实 `--check` 通过 |
| ICO 常驻门禁 | 发布打包自测调用 `--check`；CI 安装固定版本 Pillow，脚本 unittest 同步覆盖 | `package-release.tests.ps1 -SelfTest`；CI 脚本门禁步骤 |
| 窗口图标真实生效 | 构建脚本让测试二进制同样链接图标资源；新增真实原生窗口 `WM_GETICON` 用例验证大/小图标句柄 | `apply_sets_big_and_small_icons_on_a_native_window` |
| CLI logo 缺口 | 明确产品决策：无可再分发品牌资产的 CLI 使用通用机器人图标，并在代码中显式登记集合；新增变体必须登记，禁止静默回退 | `every_embedded_cli_logo_loads_and_mapping_is_complete` 内的全变体一致性断言 |
| Toast 图标兼容路径 | 删除数据目录 `toast_icon.png` 与 exe 旁 `slterm.png` 候选，只认 `assets/app-icon.png` 母版布局 | `toast_icon_only_uses_the_packaged_master_layout` |
| 诊断窗端口集合 | 诊断窗装配改为 `DiagnosticWindowPorts`，平台能力按集合扩展，不再逐项加参数 | `diagnostic_window_applies_the_icon_through_the_platform_port` |
| 发布包散装资产说明 | 发布文档明确 `assets/cli-svg` 仅作合规/诊断用途，运行期 logo 全部来自编译期嵌入 | 文档核对 |
| Agent 历史归属缓存 | 代次内预建按路径深度降序的根索引与项目名表，新 cwd 不再重复扫描全部项目 | `agent_history_attribution_uses_deepest_nested_root_within_generation`、既有归属代次用例 |
