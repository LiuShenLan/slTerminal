# 验收场景—测试锚追溯

> 登记验收场景与目标测试锚；`已自动化` 行的目标例名必须指向源码中唯一的真实测试函数，`待实现` 与 `延期` 行可登记目标名但不得计入验收。

## 决策与红线

- 每条场景保留独立核销行；实现后填入真实测试例名、执行证据或已登记豁免，不能以全量测试全绿替代逐条核销。
- 状态取 `待实现`、`已自动化`、`人工豁免`、`延期`。状态锚为 2026-11-28 的最近矩阵核销提交；此后只凭新鲜证据更新，不把初始计划状态写成当前事实。
- 场景名使用领域语言，不引入阶段号、条目号或测试分层编号；源码引符号名，测试引例名。
- 实现回归场景只登记既有行为的回归证据，不新增产品契约；人工豁免只登记真实桌面、GPU、安装器或用户观感边界。
- 场景之间的依赖与实施顺序不写入本表；本表只保存当前可复核的验收锚。

## 验收与测试

- 每次验收检查本表涉及场景是否有真实例名和新鲜输出；不得把初始计划状态写成通过结论。
- 例名解析门禁：`python scripts/check_traceability.py` 校验 `已自动化` 行锚点存在、矩阵内锚点不重复、全仓测试例名唯一。
- 最终核销同时检查排除项、敏感数据边界、跨域单点和人工豁免；任一未决场景都阻塞全量验收。
- 本表不追加流水账或问题清单。

### 跨域验收

| 验收场景 | 目标测试例名 | 状态 |
|---|---|---|
| 所有者判据可观察、可复现且不依赖内部状态 | `acceptance_user_contract_observable`、`application_close_saves_or_cancels_through_the_decision_surface`、`runtime_app_close_reports_save_failure_and_keeps_scene` | 已自动化 |
| 最终排除项没有隐藏入口或迁移占位 | `acceptance_excluded_surface_absent`、`retired_and_excluded_fields_are_absent_from_the_settings_table` | 已自动化 |
| 跨域集成不存在第二缓冲、授权或关闭通道 | `integration_single_authority_channels`、`runtime_panel_open_file_reuses_the_document_open_chain`、`runtime_git_open_reuses_the_commit_open_chain`、`runtime_project_mutations_reuse_existing_commands`、`runtime_panel_mutations_reuse_layout_commands` | 已自动化 |
| 平台或第三方能力缺失按边界降级或失败 | `integration_platform_boundary_failure` | 已自动化 |
| 不可自动化面有豁免、兜底和人工记录 | `acceptance_exemptions_registered` | 已自动化 |

### 跨域集成场景

| 验收场景 | 目标测试例名 | 状态 |
| --- | --- | --- |
| Document 全局身份 | `integration_document_global_identity` | 已自动化 |
| 跨项目视图 | `integration_cross_project_views` | 已自动化 |
| 视图身份 | `integration_view_identity_reopen` | 已自动化 |
| 侧栏显隐 | `integration_sidebar_visibility_semantics` | 已自动化 |
| PathPolicy 能力并集 | `integration_path_capability_union` | 已自动化 |
| 链接与文件身份 | `integration_links_and_file_identity` | 已自动化 |
| 会话级授权恢复 | `integration_session_grant_restore`、`snapshot_location_drift_restores_draft_with_conflict_instead_of_failing` | 已自动化 |
| 根重定位 | `integration_project_relocation` | 已自动化 |
| 最后引用关闭 | `integration_last_reference_close` | 已自动化 |
| 批量关闭 | `integration_batch_close` | 已自动化 |
| 项目移除与退出 | `integration_project_remove_and_exit` | 已自动化 |
| 崩溃恢复 | `integration_crash_recovery` | 已自动化 |
| 快照配额 | `integration_snapshot_quota` | 已自动化 |
| 终端恢复 | `integration_terminal_restore` | 已自动化 |
| PTY 上限 | `integration_pty_limit` | 已自动化 |
| 新建 cwd | `integration_new_terminal_cwd` | 已自动化 |
| 单实例与 Runtime | `integration_single_instance_runtime_parity` | 已自动化 |
| Runtime 非交互关闭 | `integration_runtime_noninteractive_close` | 已自动化 |
| 补全可信边界 | `integration_completion_trust_boundary` | 已自动化 |
| 本地学习数据 | `integration_local_learning_data` | 已自动化 |
| 终端搜索 | `integration_terminal_search` | 已自动化 |
| Git 与 Document | `integration_git_document` | 已自动化 |
| 历史删除撤销 | `nav_history_delete_quarantines_and_hides_session`、`nav_quarantine_undo_restores_deleted_session` | 已自动化 |
| 套餐凭据 | `integration_plan_credentials` | 已自动化 |
| 套餐调度 | `settings_application_page_offers_plan_balance_dialog`、`plan_balance_manual_refresh_fetches_configured_sources` | 已自动化 |
| 自定义主题 | `integration_custom_theme` | 已自动化 |
| Markdown 与 Mermaid | `integration_markdown_mermaid_final` | 延期 |
| 设置单例 | `integration_settings_singleton` | 已自动化 |
| 加密备份 | `integration_encrypted_backup_round_trips_without_touching_disk` | 已自动化 |
| 更新 | `integration_update` | 已自动化 |
| 通知与任务栏 | `integration_notification_taskbar`、`bell_and_osc9_feed_the_notification_funnel`、`process_alert_error_maps_to_failure_and_taskbar_error_only`、`tray_snapshot_publishes_accepted_agent_sessions`、`taskbar_progress_follows_the_focused_terminal` | 已自动化 |
| 语言 | `integration_language` | 已自动化 |
| 诊断与清理 | `settings_application_page_offers_diagnostics_dialog`、`diagnostics_export_respects_full_path_selection`、`cleanup_previews_and_removes_owned_candidates` | 已自动化 |

### 加密备份与恢复

| 验收场景 | 目标测试例名 | 状态 |
|---|---|---|
| 仅选工作区类别时排除设置及永久排除内容 | `workspace_only_selection_excludes_settings_credentials_and_physical_files` | 已自动化 |
| 条目篡改或口令错误时整包拒绝且零写入 | `backup_tamper_rejected_zero_write` | 已自动化 |
| 恢复中断后可由恢复点回滚 | `interrupted_apply_is_rolled_back_on_restart` | 已自动化 |
| 恢复后修改对象时撤回保留冲突项 | `staged_undo_keeps_conflicting_target_and_recovery_point` | 已自动化 |
| 跨机恢复未完成重定位前不读正文或启动 PTY | `backup_cross_machine_requires_relocation`、`backup_cross_machine_workspace_requires_relocation_before_runtime` | 已自动化 |
| 目标机缺凭据时不从包内提取凭据 | `maintenance_restore_leaves_credentials_and_unlisted_files_untouched` | 已自动化 |
| 启动维护清理无请求行的 staged 目录且不触碰活跃请求 | `maintenance_cleans_orphan_staged_directories_after_requests_settle`、`orphan_staged_directories_are_cleaned_within_the_maintenance_root`、`orphan_staged_cleanup_rejects_reparse_directories` | 已自动化 |

### 跨域约定

| 验收场景 | 目标测试例名 | 状态 |
|---|---|---|
| 文件树与补全重绑后命令一致且终端中断保留 | `command_registry_reserved_terminal_interrupt` | 已自动化 |
| 非模态操作栏不偷焦且可键盘到达 | `focus_nonmodal_no_steal` | 已自动化 |
| 模态触发控件销毁后按链还焦 | `focus_modal_fallback_after_owner_destroy` | 已自动化 |
| 重新可见只合并复核且丢弃过期结果 | `visibility_coalesces_refresh_and_drops_stale` | 已自动化 |
| 隐藏后显式保存或文件操作结果仍可查询 | `operation_result_survives_view_hidden` | 已自动化 |
| 日志、错误、备份和诊断不含敏感正文或凭据 | `sensitive_material_excluded_from_outputs`、`redaction_covers_credential_shapes` | 已自动化 |
| 性能数值具有测量条件或属于契约数值 | `performance_claims_have_conditions` | 已自动化 |

### Runtime v2

| 验收场景 | 目标测试例名 | 状态 |
|---|---|---|
| v1 方法、旧资源和旧发现格式明确拒绝 | `runtime_v1_rejected` | 已自动化 |
| 脏关闭未提供策略时返回决定错误且不弹模态 | `runtime_close_requires_decision` | 已自动化 |
| 显式 cwd 越权时不创建空 Panel 或改投活跃项目 | `runtime_cwd_does_not_fallback` | 已自动化 |
| 破坏操作状态校验失败时不执行写入 | `runtime_destructive_precondition` | 已自动化 |
| 结果不明时可按操作标识查询而不盲目重放 | `runtime_outcome_queryable` | 已自动化 |
| 端点、设置、备份和诊断不含 Runtime token | `integration_runtime_credential_boundaries`（端点／设置／凭据域）＋ `runtime_token_shape_outside_registered_fields_never_enters_backup`（备份）＋ `runtime_token_absent_from_materials`（诊断，真实 64 位 hex 形态） | 已自动化 |
| 隐藏或切项目仍收合法事件且销毁后无过期事件 | `runtime_events_visibility_and_generation` | 已自动化 |
| 存活窗口首帧后才开放控制面，断连取消排队或在途开放 | `service_publishes_discovery_only_after_explicit_open`、`destroyed_window_does_not_signal_readiness`、`queued_open_is_cancelled_when_window_clients_disconnect`、`disconnect_during_open_immediately_closes_control_plane` | 已自动化 |
| 真实 GUI 进程与真实 CLI 客户端的双进程 conformance 与事件断线矩阵 | 人工核验（豁免表登记，发布前临时双数据根执行） | 未验收 |

### 设置与持久化

| 验收场景 | 目标测试例名 | 状态 |
|---|---|---|
| 多项目与浮层修改后关闭视图不取消全局队列 | `settings_single_queue_across_views` | 已自动化 |
| 权限、损坏、高版本和字段错误严格分流 | `settings_damage_classification`、`higher_settings_version_is_read_only_and_never_overwritten`、`settings_read_failure_offers_retry_and_adopts_loaded_values`、`settings_writes_stamp_the_current_version`、`settings_status_surfaces_load_fallback_and_save_failure` | 已自动化 |
| 状态库及副本均不可恢复时隔离并明确提示 | `workspace_unrecoverable_isolated`、`workspace_missing_disaster_copy_is_not_a_valid_empty_backup`、`workspace_isolation_emits_explicit_startup_notice` | 已自动化 |
| 快照配额不足时不驱逐打开脏 Document | `snapshot_quota_does_not_evict_dirty` | 已自动化 |
| 脏编辑写入崩溃快照并在保存或关闭后清除 | `document_edits_write_and_clear_crash_snapshots` | 已自动化 |
| 异常启动先布局后对账且不重复创建 Panel | `startup_reconciles_layout_before_snapshot` | 已自动化 |
| 无主快照无活跃项目时保留并等待显式处置 | `orphan_snapshot_requires_explicit_target`、`orphan_snapshot_survives_empty_workspace_restore` | 已自动化 |
| 最终提交失败后放弃状态退出有旧状态提示 | `close_abandon_warns_about_old_state` | 已自动化 |
| 普通设置导入拒绝未知版本或凭据字段 | `settings_import_rejects_unknown_or_credentials` | 已自动化 |

### PathPolicy

| 验收场景 | 目标测试例名 | 状态 |
|---|---|---|
| 硬链接或不同词法路径按文件身份复用 Document | `path_file_identity_deduplicates_document` | 已自动化 |
| 只读根与可写根覆盖时保存按能力并集 | `path_capabilities_union_for_save` | 已自动化 |
| 链接重定向后写前重新校验并拒绝旧授权 | `path_rechecks_redirect_before_write` | 已自动化 |
| 根外文件重启后只显示重新授权占位 | `outside_document_restart_requires_authorization` | 已自动化 |
| 根外快照异常恢复不自动重读磁盘或恢复授权 | `outside_snapshot_restores_without_disk_read` | 已自动化 |
| 失去读授权后保留内容并停止刷新 | `document_retains_content_after_read_revoke` | 已自动化 |
| 项目根重定位不改绑既有 Diff 与 GitShow | `repository_binding_survives_project_relocation` | 已自动化 |
| 真实路径查重失败时保留原项目关系 | `project_realpath_dedupe_failure_preserves_relation`、`project_realpath_resolution_preserves_request_order` | 已自动化 |

### Diff

| 验收场景 | 目标测试例名 | 状态 |
|---|---|---|
| 从 Commit 打开脏 Document 时直接使用共享文本 | `diff_uses_shared_document_from_commit` | 已自动化 |
| Diff 工作区编辑在 Editor 与 Markdown 中一致 | `diff_edit_shared_document` | 已自动化 |
| 根重定位后不读取新仓库同路径 HEAD | `diff_does_not_rebind_after_relocation` | 已自动化 |
| 根外只读与另一可写根覆盖时仍可保存 | `diff_save_uses_capability_union` | 已自动化 |
| Diff 展示参数恢复且搜索与临时提示清除 | `diff_view_state_restore_clears_transients` | 已自动化 |
| 冲突快照不随源文本自动更新且不可保存 | `diff_conflict_snapshot_is_immutable` | 已自动化 |
| 隐藏期间 HEAD 变化重新可见只合并复核 | `diff_hidden_head_refresh_coalesced` | 已自动化 |
| 任一侧超限或含 NUL 时按侧降级 | `diff_large_and_binary_side_degradation` | 已自动化 |

### 系统集成

| 验收场景 | 目标测试例名 | 状态 |
|---|---|---|
| 托盘启用时关窗与托盘退出都走统一关闭 | `close_flush_success_closes_window_and_marks_clean_shutdown`、`close_flush_failure_keeps_window_and_allows_retry`、`application_global_close_commits_clean_shutdown_before_window_destroy` | 已自动化 |
| 移除显示器后窗口夹回可见工作区 | `windows_geometry_clamped_to_work_area` | 已自动化 |
| 架构或哈希不符的更新资产不安装不执行 | `update_asset_validation_rejects_mismatch` | 已自动化 |
| 更新安装前先完成脏 Document 关闭守卫 | `update_install_waits_for_close_guard_on_dirty_document` | 已自动化 |
| 桌面通知与任务栏闪烁独立判定 | `notification_and_taskbar_switches_independent` | 已自动化 |
| 错误优先且工作进度不伪造百分比 | `taskbar_priority_and_indeterminate_progress` | 已自动化 |
| 切换语言不重建工作区且缺译回退英文 | `i18n_switch_preserves_workspace` | 已自动化 |
| 清理排除活跃恢复材料且审计独立确认 | `cleanup_excludes_active_recovery_material` | 已自动化 |

### 工作区壳

| 验收场景 | 目标测试例名 | 状态 |
|---|---|---|
| 多项目切换只改变可见性、恢复实际最后焦点且实例与进程不重建 | `workspace_project_switch_preserves_instances`、`focus_project_switch_restores_memory`、`focus_project_switch_snapshots_actual_focus` | 已自动化 |
| 共享 Document 只有最后引用关闭才触发内容守卫 | `document_last_reference_close_guard` | 已自动化 |
| 批量保存失败取消关闭并保留全部 Panel 与 PTY | `workspace_batch_save_failure_cancels_close` | 已自动化 |
| 项目移除先完成守卫与删除意图再销毁资源 | `project_remove_commits_intent_before_destroy` | 已自动化 |
| 激活项目不关闭无项目浮层或其 Hooks 草稿 | `app_settings_overlay_keeps_hooks_draft` | 已自动化 |
| 移交显式 cwd 未授权时拒绝且不改投项目 | `handover_rejects_unauthorized_cwd` | 已自动化 |
| 最终退出提交失败后允许知情放弃状态 | `close_final_commit_failure_allows_explicit_abandon`、`application_exit_coordinator_allows_abandon_after_final_commit_failure`、`application_global_abandon_closes_without_clean_shutdown` | 已自动化 |
| 异常启动先布局后对账且不重复 Panel 或 PTY | `workspace_startup_layout_before_snapshots` | 已自动化 |
| 自绘标题栏提供拖动区、窗口控制与系统菜单且诊断窗同契约 | `titlebar_text_uses_brand_and_active_project`、`titlebar_renders_project_title_and_window_controls`、`titlebar_buttons_dispatch_window_commands`、`titlebar_right_click_requests_system_menu`、`diagnostic_window_renders_a_title_bar` | 已自动化 |
| 从应用目录启动时初始根回退用户主目录且不静默删除应用目录项目 | `startup_root_avoids_the_executable_directory`、`startup_root_keeps_a_shell_working_directory_outside_the_application_directory`、`application_directory_project_notice_opens_and_keep_preserves_project`、`application_directory_project_notice_remove_uses_project_close_chain` | 已自动化 |
| 启动维护失败只提供脱敏诊断与显式重试 | `diagnostic_messages_are_localized_and_sanitized`、`retry_button_returns_retry_without_starting_workspace`、`closing_diagnostic_returns_exit`、`retry_loop_reenters_same_startup_with_original_cwd`、`diagnostic_init_excludes_settings_recovery_and_background_effects`、`open_failure_requests_quit` | 已自动化 |

### Document

| 验收场景 | 目标测试例名 | 状态 |
|---|---|---|
| 跨项目 Editor 与 Diff 共享文本、撤销和冲突 | `document_shared_across_projects` | 已自动化 |
| 同项目普通视图去重而 Diff 与 GitShow 独立 | `document_duplicate_view_focuses_existing`、`ordinary_open_does_not_deduplicate_diff_or_gitshow`、`ordinary_open_keeps_diff_and_gitshow_panels` | 已自动化 |
| 文件跨扩展名改名不自动转换 Panel 类型 | `document_rename_preserves_identity_and_view` | 已自动化 |
| 另存为已打开目标时拒绝且两个 Document 不变 | `document_save_as_rejects_open_target` | 已自动化 |
| 自动保存等待全部编辑视图失焦 | `document_autosave_waits_for_all_views_to_blur` | 已自动化 |
| 批量关闭部分保存失败时保留所有 Panel | `document_batch_close_partial_save` | 已自动化 |
| 关闭集合外仍有引用时不丢弃 Document | `document_discard_respects_external_reference` | 已自动化 |
| 根重定位或外部改名不重建 Document 或视图 | `document_location_change_does_not_rebuild` | 已自动化 |

### Editor

| 验收场景 | 目标测试例名 | 状态 |
|---|---|---|
| Editor 与 Diff 编辑保存共享文本和基线 | `editor_diff_share_document` | 已自动化 |
| HTML 系统打开磁盘版本且不隐式保存 | `editor_html_system_open_does_not_save` | 已自动化 |
| GBK、非法编码和 NUL 文件分别按规则路由 | `editor_encoding_and_binary_routing` | 已自动化 |
| 全部替换确认后一次撤销回滚整次操作 | `editor_replace_all_single_undo` | 已自动化 |
| 跨大文件阈值时干净切只读、脏保留缓冲 | `editor_large_file_dirty_preserves_buffer`、`dirty_editor_external_growth_preserves_buffer_and_panel` | 已自动化 |
| 语言、换行和滚动按 ViewKey 恢复且瞬态清除 | `editor_view_state_restore`、`paged_view_restores_scroll_state_without_transients`、`extreme_restored_scroll_does_not_overflow_editor_painting_or_hit_testing`、`extreme_restored_scroll_does_not_overflow_paged_hit_testing` | 已自动化 |
| 外部改名只更新位置与显示而不换视图 | `editor_external_rename_keeps_view_type` | 已自动化 |
| Git 行标打开同 Document Diff 并定位差异 | `editor_git_marker_opens_shared_diff` | 已自动化 |

### Terminal

| 验收场景 | 目标测试例名 | 状态 |
|---|---|---|
| 新终端未给 cwd 使用项目根且非法 cwd 拒绝 | `new_terminal_cwd_defaults_to_project_root`、`new_terminal_cwd_rejects_paths_outside_project_without_changing_snapshot` | 已自动化 |
| 重启恢复可见、隐藏和已退出终端的不同运行态 | `terminal_restore_visibility_and_exit_state` | 已自动化 |
| 存活 PTY 达上限时拒绝新启动且记录不丢 | `terminal_live_pty_limit` | 已自动化 |
| 隐藏期间持续输出重新可见仍连续且只显示新画面 | `terminal_hidden_output_backpressure` | 已自动化 |
| 不可信镜像不补全不采集且接受候选不自动执行 | `terminal_trusted_line_completion_gate` | 已自动化 |
| cwd 变化丢弃旧补全且单来源失败不阻塞其他来源 | `completion_generation_and_source_failure` | 已自动化 |
| Git refs/remotes 补全只读、固定 argv、有界预算且失败不回退历史 | `refs_and_remotes_use_fixed_read_only_argv_and_shared_budgets`、`real_remotes_are_read_through_the_semantic_facade`、`real_explicit_tracking_creates_and_inherits_the_expected_upstream`、`real_remote_guesses_follow_configuration_and_refspecs`、`real_branches_cache_invalidation_and_directory_context`、`missing_git_cache_for_semantic_source_never_falls_back_to_history`、`every_git_command_disables_prompts_lazy_fetch_and_network` | 已自动化 |
| 清空学习同时取消待写并清除内存 | `learning_clear_cancels_pending_writes` | 已自动化 |
| 学习写失败可后台重试恢复且损坏库可归档重置 | `persistence_retry_recovers_after_a_real_write_failure`、`persistence_reset_archives_a_corrupt_database_and_reopens`、`settings_learning_persistence_failure_offers_retry_and_reset` | 已自动化 |
| 回滚搜索只读且不向 PTY 写搜索字节 | `terminal_search_is_read_only` | 已自动化 |
| 非聚焦或隐藏项目 OSC 52 未授权时不改剪贴板 | `terminal_osc52_authorization` | 已自动化 |

### 导航树

| 验收场景 | 目标测试例名 | 状态 |
|---|---|---|
| 导航移除项目经统一守卫与删除意图 | `navigation_project_remove_uses_workspace_guard` | 已自动化 |
| 项目 × 不升级为项目激活 | `nav_remove_does_not_activate_project` | 已自动化 |
| 根重定位检查冲突与 Hooks 且保持既有 PTY cwd | `navigation_relocation_guards_and_reassigns_history` | 已自动化 |
| 嵌套或暂不可访问根仍按词法最深匹配归属 | `navigation_history_lexical_deepest_match` | 已自动化 |
| Agent 历史独立视图、项目分组与未归属 | `agent_history_is_a_registered_side_view`、`agent_history_groups_by_project_with_unassigned_node` | 已自动化 |
| 空项目导航与空历史显示 typed 空态 | `empty_nav_and_agent_history_render_typed_empty_states`、`nav_empty_state_offers_add_entry_and_shortcut_hint` | 已自动化 |
| 导航添加项目经目录选择与真实解析，只建空项目并激活 | `add_project_command_picks_directory_and_activates_empty_project` | 已自动化 |
| 添加项目在途守卫阻止重复选择器 | `add_project_ignores_duplicate_requests_while_in_flight` | 已自动化 |
| 导航行内重命名 Enter 提交、Escape 取消 | `nav_inline_rename_commits_on_enter_and_cancels_on_escape` | 已自动化 |
| 项目移除先二次确认且取消零副作用 | `project_remove_requires_confirmation_with_terminal_count` | 已自动化 |
| 项目菜单在资源管理器中定位真实根 | `nav_project_menu_shows_root_in_explorer_via_port` | 已自动化 |
| 项目菜单上移复用统一排序且不改活跃项 | `nav_project_menu_moves_project_between_neighbors` | 已自动化 |
| 侧栏视图快捷键覆盖 Agent 历史 | `side_view_shortcut_bindings_cover_all_registered_views` | 已自动化 |
| 历史双击与 Enter 共用恢复入口 | `agent_history_double_click_restores_row` | 已自动化 |
| 相对时间六档与无效时间显示 | `relative_labels_cover_six_tiers_including_calendar_dates` | 已自动化 |
| 未归属历史恢复新项目前先确认目标根 | `navigation_unowned_restore_requires_project_confirmation`、`unowned_history_requires_explicit_confirmation`、`unowned_history_confirm_creates_project_and_terminal` | 已自动化 |
| 历史 cwd 失效可回退且注入失败不重复建终端 | `navigation_restore_fallback_and_injection_retry`、`nav_history_restore_opens_terminal_with_resume_command`、`explicit_agent_injection_reports_failure_without_a_worker` | 已自动化 |
| 历史行两行布局且无运行态状态点 | `agent_history_rows_use_two_line_layout_without_status_dot` | 已自动化 |
| 历史归属按项目快照代次实时派生并随项目重命名立即更新 | `agent_history_attribution_tracks_project_changes_by_generation`、`agent_history_attribution_follows_project_rename` | 已自动化 |
| 历史恢复失败按路径、占用与在途阶段给出 typed 提示 | `agent_history_restore_reports_path_unavailable` | 已自动化 |
| 已刷新淘汰的历史行给出陈旧提示并触发刷新 | `agent_history_restore_reports_stale_row` | 已自动化 |
| 无恢复命令时以终端创建且项目激活为成功并立即反馈 | `agent_history_restore_without_resume_succeeds_on_terminal_creation` | 已自动化 |
| 项目清理同步删除 AgentHistory 项目分区 | `view_state_project_cleanup_preserves_other_side_view_partitions` | 已自动化 |
| 连续删除的隔离批次期限彼此独立 | `quarantine_batches_have_independent_deadlines` | 已自动化 |
| 撤销点击时重新检查绝对期限与批次状态 | `quarantine_undo_rechecks_deadline` | 已自动化 |
| 删除后重启仍保留未到期撤销窗口 | `quarantine_restart_preserves_undo_window` | 已自动化 |
| 完成提交前异常退出先对账来源与副本 | `quarantine_startup_reconciles_incomplete_batch`、`history_quarantine_rows_do_not_become_a_startup_blocker` | 已自动化 |
| 撤销目标外部新增或修改时不覆盖且保留材料 | `quarantine_undo_rejects_external_target`、`quarantine_undo_reports_items_and_keeps_copies` | 已自动化 |
| 到期清理只处理安全批次并保留待处理材料 | `quarantine_startup_reconciles_orphans_and_expires_only_safe_batches` | 已自动化 |
| 导出隔离记录有界、无损且不清除材料 | `quarantine_export_zip_preserves_manifest_and_enforces_limit`、`quarantine_export_rejects_traversal_and_symlink_parents`、`nav_quarantine_export_writes_zip_without_clearing_material` | 已自动化 |
| 永久删除经显式确认并可重试 | `nav_quarantine_permanent_delete_requires_confirmation`、`quarantine_permanent_delete_requires_confirmation_and_reports_items` | 已自动化 |
| 套餐只使用专用 Windows 凭据且材料不含 token | `plan_balance_uses_dedicated_credential` | 已自动化 |
| 导航隐藏时套餐继续调度且退出后停止 | `plan_balance_runs_while_navigation_hidden`、`plan_balance_auto_tick_runs_without_navigation_and_stops_on_exit` | 已自动化 |
| 错过完整周期后才标记套餐结果过期 | `plan_balance_stale_after_full_period_and_loading_rules`、`plan_balance_stale_is_visible_from_the_settings_page` | 已自动化 |
| 导航搜索与选中态清除且滚动／展开按规则恢复 | `side_view_load_restores_existing_private_state`、`side_view_drop_saves_and_reopen_restores_persistent_state` | 已自动化 |
| 未到期隔离批次按规则恢复 | `quarantine_snapshot_hides_only_source_removed_items` | 已自动化 |

### 侧栏框架

| 验收场景 | 目标测试例名 | 状态 |
|---|---|---|
| 同槽替换销毁旧实例并取消任务 | `sideview_same_slot_replacement_destroys_instance` | 已自动化 |
| 隐藏整个侧栏再显示保留实例与运行态 | `sideview_hide_preserves_instance` | 已自动化 |
| 移除入口关闭视图且恢复入口不重新打开视图 | `side_view_host_removing_entry_closes_instance_and_restore_never_reopens`、`sideview_remove_entry_destroys_instance_and_shortcut_reopens`、`side_button_menu_removes_entry_and_closes_view` | 已自动化 |
| 跨槽移入非空槽收起源视图并保持目标实例 | `sideview_cross_slot_move_closes_source_and_keeps_target`、`side_view_host_moving_open_view_into_occupied_slot_closes_source_instance`、`side_button_menu_moves_open_view_closing_source_when_target_occupied` | 已自动化 |
| 拖拽落点按真实槽比例与按钮中心锚点计算 | `drop_target_uses_button_centers_and_slot_ends`、`drop_target_slot_split_uses_effective_ratio`、`side_drag_threshold_uses_euclidean_distance` | 已自动化 |
| 全部入口移除后仍可从固定设置按钮恢复活动栏 | `settings_button_menu_restores_entries_when_activity_bar_is_empty` | 已自动化 |
| 设置应用页可恢复已移除入口且不打开视图 | `application_page_sidebar_panel_restores_removed_entries` | 已自动化 |
| 全部入口移除后恢复保持注册顺序 | `organization_restoring_all_removed_entries_preserves_registration_order` | 已自动化 |
| 图标拖到下半区形成双槽分栏且已打开视图跟随移动 | `dragging_side_button_to_lower_slot_creates_vertical_split`、`dragging_open_view_moves_instead_of_duplicating` | 已自动化 |
| 已移除入口可从按钮菜单恢复且恢复只恢复入口 | `hidden_side_button_can_be_restored` | 已自动化 |
| 侧栏视图图标与标签单表登记 | `side_view_descriptors_cover_all_registered_views` | 已自动化 |
| 关闭重开与重启共享 ViewKey 状态并清除瞬态 | `sideview_close_and_restart_share_view_state` | 已自动化 |
| 未知、重复和非法布局字段分别归一与回退 | `sideview_restore_normalizes_invalid_layout` | 已自动化 |
| 激活项目不关闭无项目设置浮层 | `app_overlay_does_not_close_on_project_activation` | 已自动化 |
| 临时窗口压缩不覆盖用户保存的侧栏宽度 | `sidebar_temporary_compression_does_not_overwrite` | 已自动化 |
| 分隔栏 8 像素命中与主区拖拽预览提交 | `sidebar_width_divider_hit_zone_extends_eight_pixels_into_content`、`sidebar_ratio_divider_hit_zone_is_eight_pixels_on_both_sides`、`split_divider_hit_zone_is_eight_pixels_on_both_sides`、`split_divider_mouse_drag_previews_and_commits`、`split_divider_double_click_resets_ratio`、`split_divider_drag_keeps_ratio_when_geometry_cannot_fit`、`split_drag_uses_content_height_not_window_height`、`closing_cancels_and_rejects_split_drag` | 已自动化 |
| 视图状态写失败保留内存并在后续重试 | `view_state_save_failure_retains_memory` | 已自动化 |
| Agent 历史 ViewState 独立分区与项目清理 | `side_view_partition_removal_is_precise_and_clears_deleted_current_row`、`typed_side_view_state_roundtrips_through_the_registered_schema` | 已自动化 |

### Settings 面板

| 验收场景 | 目标测试例名 | 状态 |
|---|---|---|
| 浮层 Hooks 草稿与全局队列在激活项目后保留 | `settings_overlay_keeps_draft_and_queue` | 已自动化 |
| 选中页按 ViewKey 恢复而搜索与录制态清除 | `settings_page_view_state_restore` | 已自动化 |
| 多 Settings 视图同步生效值且关闭不取消队列 | `settings_views_share_global_queue` | 已自动化 |
| 终端中断与文件树复制按上下文独立绑定 | `keybinding_reserved_contexts` | 已自动化 |
| 完整主题可用、缺项零写入且使用中删除需另选 | `theme_import_complete_or_zero_write` | 已自动化 |
| Editor、Markdown、Diff 遵循同一 Document 自动保存 | `settings_document_autosave_is_global` | 已自动化 |
| 套餐不读取 CLI 凭据且专用 token 不回显 | `settings_plan_token_not_cli_credentials` | 已自动化 |
| 后台周期提交后按新周期运行且隐藏仍查询 | `settings_plan_schedule_commit_and_visibility`、`settings_task_interval_accepts_valid_and_rejects_out_of_range`、`settings_background_tasks_toggle_applies_and_persists` | 已自动化 |
| 自定义根真实目录重复拒绝且删除立即撤销授权 | `agent_root_duplicate_and_revocation` | 已自动化 |
| Hooks 外部修改时不覆盖文件或静默丢草稿 | `hooks_external_modification_guard` | 已自动化 |
| 注入提交后清理失败显示已提交与重试 | `hooks_post_commit_cleanup_failure_is_visible`、`agent_hooks_cleanup_failure_offers_cleanup_only_retry`、`cleanup_reports_leftover_materials_instead_of_swallowing_errors` | 已自动化 |
| 导入拒绝凭据／高版本且恢复默认不删凭据 Hooks | `settings_import_and_reset_preserve_secrets` | 已自动化 |
| 设置导航分组方向指示与折叠 | `settings_group_headers_show_collapse_indicator` | 已自动化 |
| Hooks 事件节点按事件折叠且不改草稿 | `hooks_event_nodes_collapse_and_expand` | 已自动化 |

### Commit

| 验收场景 | 目标测试例名 | 状态 |
|---|---|---|
| staged 与 unstaged 并存时回滚保留 staged 差异 | `integration_commit_rollback` | 已自动化 |
| 纯 staged、staged rename 和 conflict 禁用通用回滚 | `commit_rollback_disabled_shapes` | 已自动化 |
| 未暂存 deleted 从索引版本恢复而非 HEAD | `commit_deleted_restores_index_version` | 已自动化 |
| 未暂存 rename 恢复旧路径并清除新路径且不改索引 | `commit_unstaged_rename_rollback` | 已自动化 |
| 回滚前完成脏 Document 守卫且取消不写盘 | `commit_rollback_document_guard` | 已自动化 |
| Commit 打开已有脏 Document 的 Diff 使用共享文本 | `commit_opens_shared_document_diff` | 已自动化 |
| GitShow 创建后不随 HEAD 或项目根变化 | `commit_gitshow_fixed_version` | 已自动化 |
| staged added 删除先取消暂存再进回收站 | `commit_staged_added_delete_sequence` | 已自动化 |
| 无回收站时永久删除必须再次明确确认 | `commit_untracked_permanent_delete_requires_confirmation` | 已自动化 |
| RepoRoot 只读与另一可写根按能力并集判定 | `commit_rollback_capability_union` | 已自动化 |
| 菜单打开后状态变化会在写前重检并中止 | `commit_rechecks_state_before_rollback` | 已自动化 |
| 折叠、ignored 和滚动恢复且过滤与错误清除 | `commit_view_state_restore` | 已自动化 |
| 选中行可见且 Enter 复用激活链 | `commit_selected_row_is_visible_and_enter_opens` | 已自动化 |
| 无变更时显示 typed 空态而非残留加载态 | `commit_empty_project_renders_typed_empty_state` | 已自动化 |

### Markdown

| 验收场景 | 目标测试例名 | 状态 |
|---|---|---|
| 源码修改切渲染不读盘且共享最新 Document | `markdown_source_render_share_document` | 已自动化 |
| 形态、大纲、缩放和阅读位置按同一 ViewKey 恢复 | `markdown_view_state_restore` | 已自动化 |
| 危险 HTML、远程字体和外部 SVG 不执行不加载 | `markdown_unsafe_html_svg_blocked` | 已自动化 |
| 有效与无效 Mermaid 的静态渲染及错误边界 | `markdown_mermaid_static_final_capability` | 延期 |
| 远程图片点击前零请求且请求不带凭据或 Referer | `markdown_remote_image_click_authorization` | 已自动化 |
| 根外文档的相邻图片不因文档可读而获批 | `markdown_outside_document_resource_not_authorized` | 已自动化 |
| 大文档降级优先于持久渲染形态 | `markdown_large_document_degradation` | 已自动化 |
| Markdown 共享 Document 按统一自动保存触发 | `markdown_shared_document_autosave` | 已自动化 |

### Explorer

| 验收场景 | 目标测试例名 | 状态 |
|---|---|---|
| 另一项目已打开脏文件时再次打开复用 Document | `explorer_open_reuses_document` | 已自动化 |
| 树加载后链接重定向会在写前重检并拒绝 | `explorer_rechecks_links_before_mutation` | 已自动化 |
| 只读 AgentRoot 到可写 ProjectRoot 可复制而反向拒绝 | `explorer_copy_capability_union` | 已自动化 |
| 跨根剪切和目录粘贴到后代逐项拒绝 | `explorer_rejects_cross_root_cut_and_descendant_paste` | 已自动化 |
| 显式 cwd 失效时在终端打开拒绝且不留空 Panel | `explorer_terminal_open_rejects_invalid_cwd` | 已自动化 |
| 过滤与多选清除而展开、滚动和忽略开关恢复 | `explorer_view_state_restore` | 已自动化 |
| 目录单击切换展开且双击不二次切换 | `explorer_single_click_directory_toggles_and_selects`、`explorer_directory_double_click_does_not_open_terminal` | 已自动化 |
| 空目录显示 typed 空态 | `explorer_empty_directory_renders_typed_empty_state` | 已自动化 |
| 关闭视图不自动提交未确认内联编辑 | `explorer_inline_edit_not_committed_on_destroy` | 已自动化 |
| 粘贴冲突取消零修改且部分失败不回滚成功项 | `explorer_paste_conflict_and_partial_success` | 已自动化 |
| 不可见期间文件事件重新可见只合并复核 | `explorer_hidden_refresh_coalesced` | 已自动化 |
| 项目根为仓库子目录时 Git 读取不扩大树根 | `explorer_repo_root_does_not_expand_tree_root` | 已自动化 |

### Agent 全局文件

| 验收场景 | 目标测试例名 | 状态 |
|---|---|---|
| 新 AgentRoot 默认可读但写入和终端分别拒绝 | `agent_root_default_capabilities` | 已自动化 |
| 开启写入不隐含终端 cwd 能力 | `agent_files_write_does_not_imply_terminal` | 已自动化 |
| 链接别名指向同一真实目录时不形成重复根 | `agent_root_real_directory_dedup` | 已自动化 |
| 删除根后 Document 保留且既有 PTY 不被强杀 | `agent_root_delete_preserves_document_and_pty` | 已自动化 |
| 多根覆盖同一文件时保存按能力并集与撤销更新 | `agent_root_capability_union_and_revoke` | 已自动化 |
| 跨根复制逐项执行而跨根剪切拒绝 | `agent_files_cross_root_copy_and_cut` | 已自动化 |
| 根层过滤不读取被隐藏内容且不是授权 | `agent_files_filter_is_not_authorization` | 已自动化 |
| 从 Agent 树打开同一文件仍复用共享 Document | `agent_files_open_reuses_document` | 已自动化 |
| 展开、当前行和滚动恢复而多选与错误清除 | `agent_files_view_state_restore` | 已自动化 |
| 目录箭头跟随真实展开态 | `agent_files_directory_arrow_tracks_expansion` | 已自动化 |
| 无 Agent 根时显示 typed 空态 | `empty_agent_files_renders_typed_empty_state` | 已自动化 |
| 根改路径后旧授权与相对视图状态不套用 | `agent_root_path_change_resets_state_and_authorization` | 已自动化 |
| 不可见或根收起时释放监听且无过期结果回填 | `agent_files_visibility_controls_watchers` | 已自动化 |
| 缺失根只进未发现组、不读取不监听且过滤命中自动展开 | `agent_files_missing_roots_are_grouped_filtered_and_rescan_is_visible` | 已自动化 |
| 手动与自动重扫合并请求，失败保留上次根基准 | `agent_files_manual_rescan_merges_and_keeps_roots_on_failure` | 已自动化 |
| 首帧根设置读取失败保留内置根并显示专用错误 | `agent_files_initial_scan_failure_keeps_builtin_roots` | 已自动化 |
| 暂时缺失根分区在普通保存中保留且重新出现后恢复 | `agent_files_missing_root_partition_survives_save_and_restores_on_discovery` | 已自动化 |
| 视图未打开时设置删除根仍清理持久分区 | `agent_files_settings_removal_cleans_partition_without_open_view` | 已自动化 |
| 根设置读取失败与未解析条目在设置页显示专用错误 | `agent_roots_dialog_surfaces_load_error_and_unresolved_items` | 已自动化 |
| 旧版 Agent 文件根身份按无记录处理且不设损坏屏障 | `agent_files_outdated_state_resets_without_damage_barrier` | 已自动化 |
| 旧版根身份没有可删除分区且清理不改写记录 | `view_state_agent_root_cleanup_ignores_outdated_root_identity` | 已自动化 |
| 根身份版本先分类、同 id 改路径为新身份且按 id 删除全部分区 | `agent_files_state_version_is_classified_before_fields`、`agent_files_identity_allows_moved_root_partitions_and_removes_all_by_id` | 已自动化 |
| 合法自定义根目录缺失与配置损坏分别归类 | `production_registry_classifies_missing_root_as_missing_not_unresolved` | 已自动化 |
| 根路径身份只接受词法绝对路径 | `agent_files_root_path_rejects_relative_and_control_characters` | 已自动化 |

### GitShow

| 验收场景 | 目标测试例名 | 状态 |
|---|---|---|
| HEAD 前进或根重定位后仍显示创建时版本 | `gitshow_fixed_commit_after_head_move` | 已自动化 |
| 同一固定版本重复打开聚焦且不重读 | `gitshow_duplicate_view_focuses` | 已自动化 |
| 手动刷新只重读同一固定对象 | `gitshow_refresh_reads_same_object` | 已自动化 |
| 固定对象不可用时保留错误且不回退工作区 | `gitshow_missing_object_preserves_error` | 已自动化 |
| 大文件或二进制按阈值降级且系统打开不写工作区 | `gitshow_large_and_binary_degradation` | 已自动化 |
| 固定身份与布局恢复而搜索、滚动和焦点清除 | `gitshow_view_state_restore` | 已自动化 |

### 实现回归场景

> 这些场景细化所有者既有行为或设计约束，只保留回归证据，不新增产品契约。

| 回归场景 | 目标测试例名 | 状态 |
| --- | --- | --- |
| 关闭意图各提交边界崩溃后按真实持久阶段对账 | `close_commit_crash_reopens_with_exact_persistent_stage` | 已自动化 |
| 渲染帧仍强持已销毁触发控件句柄时跳过失效 owner | `focus_modal_skips_destroyed_rendered_trigger` | 已自动化 |
| 模态约束 GPUI 原生 Tab 与直接焦点入口 | `focus_modal_syncs_gpui_focus_back_inside` | 已自动化 |
| 非模态原生 Tab 落入旧帧失效节点时恢复可用祖先 | `focus_sync_recovers_destroyed_nonmodal_tab_stop` | 已自动化 |
| 非模态销毁重绘导致句柄完全释放后恢复父链与输入 | `focus_sync_recovers_destroyed_nonmodal_after_redraw` | 已自动化 |
| 无重绘销毁导致句柄完全释放后恢复父链 | `focus_sync_recovers_released_nonmodal_without_redraw` | 已自动化 |
| 无重绘注销且句柄完全释放后回退工作区 | `focus_sync_recovers_released_unregistered_without_redraw` | 已自动化 |
| 主动 blur 不被非模态焦点恢复覆盖 | `focus_sync_preserves_explicit_blur` | 已自动化 |
| 无重绘注销当前焦点后恢复项目记忆 | `focus_sync_recovers_unregistered_focus` | 已自动化 |
| 焦点恢复后的补帧重建文本输入处理器 | `focus_modal_restores_input_handler_after_focus_lost`、`focus_explicit_sync_restores_input_handler` | 已自动化 |
| 模态子控件销毁或隐藏后恢复存活模态根 | `focus_modal_restores_after_focused_child_destroyed`、`focus_modal_restores_after_focused_child_hidden` | 已自动化 |
| 布局操作保留实例与焦点 | `move_view_reuses_panel_and_focuses_moved_terminal`、`merge_groups_preserves_instances_and_focuses_actual_active`、`split_existing_view_moves_panel_without_starting_another_terminal`、`resize_split_changes_only_geometry`、`layout_menu_moves_active_view_to_next_group`、`layout_menu_splits_and_merges_existing_view`、`split_divider_keyboard_resize_preserves_focus`、`layout_focus_failure_does_not_commit_candidate`、`layout_request_focus_failure_does_not_commit_candidate`、`closing_terminal_with_focused_collapsing_divider_restores_remaining_panel`、`layout_menu_shortcut_is_scoped_to_project_content`、`single_view_group_does_not_open_empty_layout_menu`、`modal_layout_command_is_rejected_without_side_effects`、`invalid_layout_target_preserves_snapshot_instances_and_focus` | 已自动化 |
| 页签横向溢出与完整列表不丢失视图且焦点跟随激活项 | `clicking_a_tab_reuses_its_panel_and_restores_real_focus`、`complete_list_activates_every_view_without_recreating_panels`、`dismissing_complete_list_preserves_active_and_restores_real_focus`、`narrow_tab_bar_scrolls_horizontally_without_losing_views`、`view_activation_candidate_is_independent_of_view_kind` | 已自动化 |
| 页签与侧栏使用人类可读 typed 标题且随语言热切换 | `tab_titles_use_human_labels`、`sidebar_and_panel_labels_have_complete_translations` | 已自动化 |
| 项目重命名与排序保持身份、布局、实例和活跃关系 | `project_rename_and_reorder_preserve_identity_layout_and_instances` | 已自动化 |
| 项目打开完成重入不重复创建任务 | `project_open_completion_reentry_does_not_duplicate_tasks` | 已自动化 |
| 关闭或窗口销毁前排空待处理项目打开移交 | `closing_drains_pending_project_open_handovers`、`destroyed_window_drains_pending_project_open_handovers` | 已自动化 |
| 系统目录解析拒绝不存在目录并归一目录联接 | `system_resolver_requires_an_existing_directory`、`system_resolver_normalizes_directory_junction` | 已自动化 |
| 补全高亮索引统一为 grapheme 且覆盖宽字符、组合字符与引号 | `prefix_and_substring_match_indices_are_grapheme_aligned`、`fuzzy_match_indices_are_grapheme_aligned`、`case_folded_match_indices_keep_grapheme_units`、`completed_paths_report_grapheme_match_indices` | 已自动化 |

### 人工豁免场景

> 仅登记真实桌面、GPU、安装器或用户观感边界；兜底用例与人工核验记录见[测试豁免表](exemptions.md)。

| 验收场景 | 豁免登记 | 状态 |
|---|---|---|
| 真实托盘图标、菜单点击与通知区视觉 | 豁免表“真实托盘交互”行 | 人工豁免 |
| 真实窗口材质与本地背景图合成观感 | 豁免表“真实 DWM 材质渲染与壁纸 GPU 合成”行 | 人工豁免 |
| 真实系统通知投递与任务栏进度视觉 | 豁免表“真实系统 toast 投递”与“真实任务栏进度投递”行 | 人工豁免 |
| 真实输入法候选窗、CJK 排版与公式观感 | 豁免表“渲染与系统观感的人工验收面”各行 | 人工豁免 |
| 真实安装器覆盖安装与更新移交 | 豁免表“真实 setup.exe 覆盖安装与 helper 提权链”行 | 人工豁免 |
