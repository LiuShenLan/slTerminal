# explorer

> Explorer 文件操作编排与侧栏渲染：树事实仍只属 `ExplorerRuntime`。

## 决策与红线

- **共享执行体**：新建、重命名、删除、粘贴与剪贴板只经 `app_shell/CLAUDE.md` 的共享服务；行菜单与命令目录只产生意图，本层只保留树交互与刷新。原因：树视图不得自建写盘、授权或剪贴板通道。边界：写前路径解析、授权代次与失败处理归共享服务；成功只刷新受影响目录。
- **删除确认**：删除先展示确认；回收站不可用时保留待永久确认集合，不隐式永久删除。原因：破坏性操作必须由用户显式二次确认。边界：确认面文案与路径来自同一待执行意图。
- **过滤索引**：非空查询经既有目录读取请求链后台有界递归，只临时展开未请求目录取得请求后立即收回，不改变用户展开；命中文件名或项目相对路径并保留祖先。构建中保留现有树并显示加载，超限显示截断，无命中显示 typed 无匹配与清除，根读取失败显示错误与重试。索引不跟随目录链接递归、不读取根外、不绕过授权；watcher 与文件操作使其失效并重建。原因：深层文件可查，但过滤不得扩大读取边界或改写树事实。边界：查询与命中集合是瞬态；渲染与键盘共用同一投影。
- **点击与状态**：单击同时单选并对目录切换展开，双击目录不二次切换；文件双击与菜单打开走统一文件路由。多选态唯一定义为 `multi_selection.len() > 1`：Ctrl 单击切换集合并同步当前行为被点行或剩余可见最前成员，右键集合内保留并锚定当前行、集合外或双击收敛单选，可见性裁剪同步当前行；Enter/F2/Delete/Copy/Cut/Paste 与菜单共用 `file_tree_actions` 策略，命中不可用时阻断并投递同因应用内提示。Git 状态字母与被忽略状态消费同一状态投影：被忽略条目始终显示且可操作，忽略目录只报目录条目时全部后代继承忽略，自身非忽略状态优先；仅名称以次要文字色暗淡，不再渲染 I 字母徽标；过滤索引同样进入忽略目录。颜色只引用主题语义 token。原因：目录展开必须单击可达，双击序列又不得反转首击结果；选择、展开与打开是不同副作用，忽略状态不得隐藏或改写树模型。边界：多选集合不持久化；非仓库或状态失败时不做暗淡并保留最近快照。

- **链接对象与目标分离**：目录/文件链接照常显示与展开；删除、重命名、复制按条目解析，只操作链接对象并保留目标，复制沿用 reparse 数据。进入链接后的新建、重命名、删除、复制作用于目标内容。计划与执行复核链接目标文本与条目身份，改指即失败且零副作用。循环链接在后台读取前收敛为显式状态，不递归。原因：链接条目与目标内容是不同对象，能力与副作用必须分开判定。边界：目录复制中的链接保留为链接对象；损坏链接只保留展示与提示，不打开或展开。

- **复制路径确认**：Explorer 与 Agent Files 的复制路径成功后，侧栏就地显示 1.5 秒确认；反馈按 SideView 实例独立过期，不持久化、不跨视图泄漏。原因：复制路径是纯剪贴板动作，需要即时反馈但不应进入通知队列。边界：剪贴板写入为 best-effort，无法回报失败时按成功处理。
- **行交互一致性**：右键菜单锚定右键行并在点击菜单外部或 Escape 时收起；行具备 hover、选中与键盘焦点态；方向键在可见行间移动，Left 折叠或返回父级，Right 展开或进入首个子行，Enter 打开，F2 重命名。重命名与新建共用平台名称校验器，非法名称保留输入并显示 typed 提示。原因：菜单固定角落与静默关闭会让目标行与操作脱节。边界：键盘顺序按渲染过滤后的可见行，过滤输入聚焦时不抢占按键。
- **树行视觉**：行渲染经 `file_tree_row` 共享布局与缩进辅助线；目录按展开态、文件按类型映射取图标，损坏链接回退默认文件图标；内联新建缩进到目标子项层。原因：层级视觉与 Agent 文件树、Commit 行单点一致，避免几何漂移。边界：行高与缩进常量只在共享模块定义，本模块不另写。

## 验收与测试

- `explorer_single_click_directory_toggles_and_selects`、`explorer_directory_double_click_does_not_open_terminal` 覆盖点击、双击、多选与菜单打开。
- `explorer_menu_creates_renames_and_deletes_through_shared_executor`、`explorer_menu_copy_paste_uses_the_shared_service` 覆盖共享执行体与真实落盘。
- `explorer_git_status_and_ignored_entries_are_rendered` 覆盖状态投影、忽略行始终显示与忽略目录展开；`explorer_filter_index_includes_ignored_entries` 覆盖过滤索引进入忽略目录。
- `explorer_filter_index_finds_nested_files_and_keeps_ancestors`、`explorer_filter_no_match_uses_typed_empty_state`、`explorer_filter_index_failure_offers_retry` 覆盖过滤索引的深层命中、祖先保留、无匹配与失败重试。
- `explorer_tree_rows_align_columns_and_render_indent_guides`、`agent_files_tree_rows_share_depth_layout_and_guides`、`inline_create_rows_align_with_target_directory_depth` 覆盖共享树行几何、辅助线与内联新建缩进。
