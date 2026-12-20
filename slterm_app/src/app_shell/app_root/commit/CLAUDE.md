# commit

> Commit 破坏性写确认面：只渲染决定与分派既有写入口。

## 决策与红线

- **默认取消**：确认面显示目标完整路径与丢弃范围，默认动作是取消；无脏 Document 时提供显式执行按钮。原因：回滚与删除不可逆，焦点或回车不得直接落盘。
- **脏正文唯一决定面**：目标 Document 脏时同一面提供保存／丢弃／取消，保存成功回执后才继续原写意图；取消保持磁盘与正文不变。原因：不得复制第二套关闭决定面或静默丢弃正文。边界：不在本层伪造回执。
- **状态读取与键盘**：首载失败显示错误与重试，已有数据失败显示 stale 与刷新，二者与菜单刷新、F5 共用同一失效缓存入口；过滤无命中显示 typed 无匹配与清除，不复用「无变更」。行支持 Home／End／PageUp／PageDown 选中移动与 F5 刷新。原因：等待、失败、无匹配与无变更必须是不同事实。边界：刷新只重读状态，不重建视图或写布局。
- **渲染无副作用**：本目录只构造确认面元素并分派 AppRoot 方法，不探测 Git、不修改状态；颜色只引用主题语义 token。原因：确认展示不等于授权。
- **行动作可用态**：打开／回滚／删除共用 `commit_row_action_availability`，直接复用既有 `open_kind`、`rollback_availability` 与删除资格；菜单与键盘 Enter／Delete／Ctrl+R 命中不可用时均阻断并按同一原因投递 typed 应用内提示，不打开确认面、不写盘。原因：键盘绕过禁用态会让不可行操作静默失败。边界：实际执行仍经统一确认面与 AppRoot 授权复核。

## 验收与测试

- `commit_delete_requires_confirmation_and_cancel_keeps_file`、`commit_untracked_permanent_delete_requires_confirmation` 覆盖完整路径确认与默认取消。
- `commit_rollback_dirty_document_can_continue_without_saving`、`commit_rollback_dirty_document_saves_before_execution` 覆盖脏正文丢弃与保存后继续写。
- `commit_initial_failure_shows_error_and_retry`、`commit_stale_status_exposes_refresh_entry`、`commit_filter_no_match_shows_typed_empty_state`、`commit_home_end_and_page_keys_move_selection`、`commit_f5_refreshes_status_and_bypasses_cache` 覆盖状态错误、过期、过滤空态与键盘。
