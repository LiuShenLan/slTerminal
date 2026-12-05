# 主题库

> 版本化主题文档、自定义主题文件与单文件 JSON 导入；运行时值权威在 `slterm_settings`。

## 决策与红线

- **职责分层**：`document` 拥有版本化 JSON 信封，`store` 拥有自定义主题文件和有界导入；运行时定义值的唯一权威仍是 `slterm_settings`。原因：格式与持久化不应复制值模型。
- **主题文档**：版本化 JSON 信封，root／terminal／ui 未知字段拒绝；`extensions` 是显式开放命名空间。内置主题由同一文档形态生成。原因：导入与内置目录共用同一格式，扩展命名空间必须可保留。
- **单文件导入**：外部 JSON 与库内文件共用有界读取，完整解析校验后才调用既有 `import`；不读取 ZIP、不展开包资源、不改写来源文件，失败不产生库内部分写入。原因：导入授权只覆盖本次选择的文件。
- **冷路径同步**：主题文件检查与导入是冷路径同步操作，不落渲染回调。原因：文件读取不得阻塞前台绘制。
- **Revision 前置条件**：自定义主题写入带 revision 前置条件，过期写入被拒绝。原因：并发编辑不得静默覆盖。边界：过期写入零覆盖，调用方必须重读后再写。
- **管理入口单点**：设置页对话框只经 `store` 的 `rename`（显示名冲突与修订）、`resolve_theme_deletion`、`import_json_file` 执行；UI 编排与当前主题选择见 `app_root/CLAUDE.md`「主题库管理」。原因：选择、改名与删除必须复用同一库规则。边界：列表、导入、改名与删除都在后台执行；当前主题身份用自定义 id 优先、否则内置显示名。
- **完整 token 映射**：主题只承载完整语义 token 与 ANSI 16 映射；缺槽、非法色值一律拒绝，不生成部分主题；`extensions` 未知字段按开放命名空间保留。不做对比度校验或自动回退。原因：配色单点与仅暗色是产品约束。

## 验收与测试

- 命令见 `.claude/docs/operations/commands.md`。
- 必测面：文档信封往返与未知字段拒绝、`extensions` 开放命名空间、文件尺寸上限、非法 JSON 与缺项零写入、revision 前置条件、单文件导入完整 token 映射。
- GPUI 用例覆盖文件选择取消（`theme_library_import_cancel_resets_busy_without_error`）、合法/非法导入（`theme_library_imports_picked_file_and_rejects_invalid_json`，含失败后忙态复位）与对话框关闭。

## 操作

- 新增主题：以主题文档形态加入内置目录；不做对比度校验或提示。
- 修改文档格式：同步 schema 版本、解析逻辑与导入用例。
