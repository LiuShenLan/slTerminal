//! 更新提示：检查结果经壳事件进入前台，提示只消费封闭结果。

use super::settings_pages::{focus_workspace, open_settings};
use super::*;
use crate::notify::AlertSeverity;
use crate::update_check::{RELEASE_DOWNLOAD_PREFIX, UpdateAsset, UpdateCheckResult};

fn update_result() -> UpdateCheckResult {
    let version = "9.9.9".to_owned();
    UpdateCheckResult {
        current: env!("CARGO_PKG_VERSION").to_owned(),
        latest: version.clone(),
        update_available: true,
        manual_reinstall: false,
        asset: Some(UpdateAsset {
            version: version.clone(),
            name: format!("slTerminal-{version}-x64.exe"),
            url: format!("{RELEASE_DOWNLOAD_PREFIX}v{version}/slTerminal-{version}-x64.exe"),
            size: Some(1024),
            digest: Some("a".repeat(64)),
        }),
    }
}

/// 检查结果打开提示；跳过版本关闭提示并写入抑制状态。
#[gpui::test]
fn update_available_opens_prompt_and_skip_suppresses_version(cx: &mut TestAppContext) {
    crate::update_download::reset_session();
    let (root, mut window, _state) = open_root(cx);
    let result = update_result();
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.on_update_available(result, window, cx);
        });
    });
    draw_frame(&mut window);
    assert!(window.debug_bounds("update-prompt").is_some());
    assert!(window.debug_bounds("update-download").is_some());
    assert!(window.debug_bounds("update-remind").is_some());

    let skip = window.debug_bounds("update-skip").unwrap();
    window.simulate_click(skip.center(), Modifiers::default());
    draw_frame(&mut window);
    assert!(window.debug_bounds("update-prompt").is_none());
    // 状态写盘在后台；等待任务完成后再断言抑制生效。
    for _ in 0..4 {
        window.run_until_parked();
        cx.run_until_parked();
    }
    assert!(
        !crate::update_check::should_prompt("9.9.9"),
        "跳过版本后不得再次提示"
    );
}

/// 设置「应用」页提供手动检查入口。
#[gpui::test]
fn settings_application_page_offers_manual_update_check(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    focus_workspace(&root, &mut window);
    open_settings(&mut window);
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("settings-check-updates").is_none(),
        "默认页不得出现检查入口"
    );

    let page = window.debug_bounds("settings-page-application").unwrap();
    window.simulate_click(page.center(), Modifiers::default());
    draw_frame(&mut window);
    assert!(window.debug_bounds("settings-check-updates").is_some());
}

/// 手动检查结果：有更新开提示，已是最新与失败只经应用内通知。
#[gpui::test]
fn manual_update_check_result_routes_to_prompt_and_notices(cx: &mut TestAppContext) {
    crate::update_download::reset_session();
    crate::notify::reset_in_app_notices_for_test();
    let (root, mut window, _state) = open_root(cx);

    // 已是最新：Info 通知，不开提示。
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.finish_manual_update_check(
                Ok(UpdateCheckResult {
                    current: env!("CARGO_PKG_VERSION").to_owned(),
                    latest: env!("CARGO_PKG_VERSION").to_owned(),
                    update_available: false,
                    manual_reinstall: false,
                    asset: None,
                }),
                window,
                cx,
            );
        });
    });
    root.update(cx, |root, cx| root.poll_in_app_notices(cx));
    draw_frame(&mut window);
    assert!(window.debug_bounds("update-prompt").is_none());
    let infos = root.read_with(cx, |root, _| {
        root.in_app_notices
            .iter()
            .filter(|notice| notice.severity == AlertSeverity::Info)
            .count()
    });
    assert_eq!(infos, 1, "已是最新必须给出应用内反馈");

    // 失败：Error 通知，不开提示。
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.finish_manual_update_check(Err("network down".to_owned()), window, cx);
        });
    });
    root.update(cx, |root, cx| root.poll_in_app_notices(cx));
    draw_frame(&mut window);
    assert!(window.debug_bounds("update-prompt").is_none());
    let errors = root.read_with(cx, |root, _| {
        root.in_app_notices
            .iter()
            .filter(|notice| notice.severity == AlertSeverity::Error)
            .count()
    });
    assert_eq!(errors, 1, "检查失败必须给出应用内错误");

    // 有更新：手动检查绕过版本抑制，直接打开提示。
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.finish_manual_update_check(Ok(update_result()), window, cx);
        });
    });
    draw_frame(&mut window);
    assert!(window.debug_bounds("update-prompt").is_some());
}

/// 已就绪的缓存资产直接进入安装阶段。
#[gpui::test]
fn ready_download_shows_install_action(cx: &mut TestAppContext) {
    crate::update_download::reset_session();
    let result = update_result();
    let asset = result.asset.as_ref().unwrap();
    crate::update_download::set_status_for_test(
        asset,
        crate::update_download::DownloadStatus::Ready {
            path: std::path::PathBuf::from("D:/updates/installer.exe"),
            bytes: 1024,
        },
    );
    let (root, mut window, _state) = open_root(cx);
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.on_update_available(result, window, cx);
        });
    });
    draw_frame(&mut window);
    assert!(window.debug_bounds("update-install").is_some());
    assert!(window.debug_bounds("update-download").is_none());
}

/// 更新预约必须经统一关闭守卫：脏 Document 先取得决定，关闭未完成不得确认。
#[gpui::test]
fn update_install_waits_for_close_guard_on_dirty_document(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("note.txt");
    std::fs::write(&source, "old").unwrap();
    std::fs::create_dir_all(temp.path().join("updates")).unwrap();
    let (root, mut window, _state) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, temp.path().to_str().unwrap());
    super::documents::open_document(
        &root,
        &mut window,
        PROJECT_A,
        GROUP_A,
        CanonicalPath::new(&source).unwrap(),
    );
    let editor = root.read_with(cx, |root, cx| {
        root.projects[&project_id(PROJECT_A)]
            .read(cx)
            .panels
            .values()
            .find_map(|panel| panel.editor().cloned())
            .unwrap()
    });
    window.update(|window, cx| {
        editor.update(cx, |view, cx| {
            gpui::EntityInputHandler::replace_text_in_range(view, None, "local ", window, cx);
        });
    });
    let root_path = temp.path().to_path_buf();
    root.update(cx, |root, _| {
        root.set_update_install_arm_for_test(std::sync::Arc::new(move |asset| {
            crate::update_download::handoff::UpdateInstallGuard::arm_for_test(&root_path, asset)
        }));
    });

    let started = window
        .update(|window, cx| {
            root.update(cx, |root, cx| {
                root.begin_update_install(update_result(), window, cx)
            })
        })
        .unwrap();
    assert_eq!(
        started,
        crate::app_shell::app_root::update_install::UpdateInstallStart::NeedsDecision,
        "脏 Document 必须先取得关闭决定"
    );
    assert!(
        root.read_with(cx, |root, _| root.close_decision.is_some()),
        "关闭决定面必须出现"
    );
    assert!(
        temp.path().join("updates/install-pending.json").exists(),
        "守卫必须先写待定预约"
    );
    assert!(
        !temp.path().join("updates/install-next.json").exists(),
        "关闭完成前不得留下安装授权"
    );

    window.update(|window, cx| {
        let _ = root.update(cx, |root, cx| root.cancel_close_decision(window, cx));
    });
    assert!(
        !temp.path().join("updates/install-next.json").exists(),
        "取消关闭不得确认安装"
    );
    assert!(
        !temp.path().join("updates/install-pending.json").exists(),
        "取消关闭必须撤销待定预约"
    );
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("update-prompt").is_some(),
        "取消关闭后必须恢复更新提示，说明安装未进行"
    );
}

/// 关闭决定完成后自动继续原预约：只有用户显式取消关闭才撤销预约。
#[gpui::test]
fn update_install_reservation_survives_completed_close_decision(cx: &mut TestAppContext) {
    use super::close::application_markdown_fixture;
    use crate::app_shell::app_root::close_decision::CloseDecisionChoice;
    use crate::update_download::handoff::UpdateInstallGuard;

    let mut fixture = application_markdown_fixture(cx, false);
    std::fs::create_dir_all(fixture._temp.path().join("updates")).unwrap();
    let updates_root = fixture._temp.path().to_path_buf();
    fixture.root.update(cx, |root, _| {
        root.set_update_install_arm_for_test(std::sync::Arc::new(move |asset| {
            UpdateInstallGuard::arm_for_test(&updates_root, asset)
        }));
    });

    let started = fixture
        .window
        .update(|window, cx| {
            fixture.root.update(cx, |root, cx| {
                root.begin_update_install(update_result(), window, cx)
            })
        })
        .unwrap();
    assert_eq!(
        started,
        crate::app_shell::app_root::update_install::UpdateInstallStart::NeedsDecision,
        "脏 Document 必须先取得关闭决定"
    );
    assert!(
        fixture
            .root
            .read_with(cx, |root, _| root.close_decision.is_some()),
        "关闭决定面必须出现"
    );

    // 完成决定（丢弃）：关闭继续推进，预约不得被当作显式放弃。
    fixture.window.update(|window, cx| {
        fixture
            .root
            .update(cx, |root, cx| {
                root.resolve_close_decision(CloseDecisionChoice::Discard, window, cx)
            })
            .unwrap();
    });
    fixture.window.run_until_parked();

    assert!(
        fixture
            .root
            .read_with(cx, |root, _| root.update_install.is_some()),
        "决定完成后预约必须保留，只允许显式取消撤销"
    );
    assert!(
        fixture
            .root
            .read_with(cx, |root, _| root.close_in_progress || root.close_completed),
        "决定完成后必须继续原关闭链"
    );
    assert!(
        !fixture
            ._temp
            .path()
            .join("updates/install-next.json")
            .exists(),
        "关闭真正完成前不得留下安装授权"
    );

    drop(fixture.root);
    cx.update(|_| {});
    fixture
        .runtime
        .shutdown(SingleInstanceCleanup::Succeeded)
        .unwrap();
}

/// 模态占用时更新提示必须排队：真正打开前不得写入 prompted。
#[gpui::test]
fn update_prompt_queues_while_modal_is_active_and_marks_only_after_opening(
    cx: &mut TestAppContext,
) {
    crate::update_download::reset_session();
    let version = "9.9.7".to_owned();
    let (root, mut window, _state) = open_root(cx);
    focus_workspace(&root, &mut window);
    open_settings(&mut window);
    draw_frame(&mut window);
    let page = window.debug_bounds("settings-page-appearance").unwrap();
    window.simulate_click(page.center(), Modifiers::default());
    draw_frame(&mut window);
    let open = window.debug_bounds("settings-open-theme-library").unwrap();
    window.simulate_click(open.center(), Modifiers::default());
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("theme-library-dialog").is_some(),
        "必须先占用一个模态"
    );

    let mut result = update_result();
    result.latest = version.clone();
    window.update(|window, cx| {
        root.update(cx, |root, cx| root.on_update_available(result, window, cx));
    });
    assert!(
        root.read_with(cx, |root, _| root.update_prompt.is_none()),
        "模态占用时提示不得抢焦点"
    );
    assert!(
        crate::update_check::should_prompt(&version),
        "提示真正打开前不得登记 prompted"
    );

    window.simulate_keystrokes("escape");
    draw_frame(&mut window);
    assert!(window.debug_bounds("theme-library-dialog").is_none());
    window.update(|window, cx| {
        root.update(cx, |root, cx| root.retry_pending_update_prompt(window, cx));
    });
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("update-prompt").is_some(),
        "模态释放后必须打开排队提示"
    );
    for _ in 0..4 {
        window.run_until_parked();
        cx.run_until_parked();
    }
    assert!(
        !crate::update_check::should_prompt(&version),
        "提示打开后才能登记 prompted"
    );
}

/// 下载阶段展示进度并可取消：取消后回到可再次下载状态。
#[gpui::test]
fn update_prompt_shows_download_progress_and_cancel_returns_to_available(cx: &mut TestAppContext) {
    crate::update_download::reset_session();
    crate::notify::reset_in_app_notices_for_test();
    let (root, mut window, _state) = open_root(cx);
    let result = update_result();
    let asset = result.asset.clone().unwrap();
    crate::update_download::set_status_for_test(
        &asset,
        crate::update_download::DownloadStatus::Downloading {
            downloaded: 50,
            total: Some(100),
        },
    );
    window.update(|window, cx| {
        root.update(cx, |root, cx| root.on_update_available(result, window, cx));
    });
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("update-downloading").is_some(),
        "下载中必须显示进度"
    );
    assert!(
        window.debug_bounds("update-cancel-download").is_some(),
        "下载中必须提供取消"
    );
    assert!(
        window.debug_bounds("update-download").is_none(),
        "下载中不得重复提供下载按钮"
    );

    crate::update_download::set_status_for_test(
        &asset,
        crate::update_download::DownloadStatus::Downloading {
            downloaded: 80,
            total: Some(100),
        },
    );
    root.update(cx, |root, cx| root.refresh_update_download_progress(cx));
    assert_eq!(
        root.read_with(cx, |root, _| root.update_download_progress_for_test()),
        Some((80, Some(100))),
        "进度必须从会话投影到提示面"
    );

    let cancel = window.debug_bounds("update-cancel-download").unwrap();
    window.simulate_click(cancel.center(), Modifiers::default());
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("update-download").is_some(),
        "取消后必须恢复可再次下载"
    );
    assert!(
        matches!(
            crate::update_download::status(&asset),
            crate::update_download::DownloadStatus::Absent
        ),
        "取消必须作废下载会话"
    );
    root.update(cx, |root, cx| root.poll_in_app_notices(cx));
    let settled = root.read_with(cx, |root, _| {
        root.in_app_notices
            .iter()
            .any(|notice| notice.action == Some(crate::notify::NoticeAction::ReopenUpdatePrompt))
    });
    assert!(!settled, "用户取消不得产生完成回执通知");
    crate::update_download::reset_session();
}

/// 提示关闭后下载完成：应用内通知保留可安装事实并可重开安装提示。
#[gpui::test]
fn download_completion_after_prompt_closed_notifies_and_reopens_install_prompt(
    cx: &mut TestAppContext,
) {
    crate::update_download::reset_session();
    crate::notify::reset_in_app_notices_for_test();
    let (root, mut window, _state) = open_root(cx);
    let result = update_result();
    let asset = result.asset.clone().unwrap();
    crate::update_download::set_status_for_test(
        &asset,
        crate::update_download::DownloadStatus::Downloading {
            downloaded: 10,
            total: Some(100),
        },
    );
    window.update(|window, cx| {
        root.update(cx, |root, cx| root.on_update_available(result, window, cx));
    });
    draw_frame(&mut window);
    let remind = window.debug_bounds("update-remind").unwrap();
    window.simulate_click(remind.center(), Modifiers::default());
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("update-prompt").is_none(),
        "稍后提醒必须关闭提示面"
    );

    crate::update_download::set_status_for_test(
        &asset,
        crate::update_download::DownloadStatus::Ready {
            path: std::path::PathBuf::from("D:/updates/installer.exe"),
            bytes: 1024,
        },
    );
    window.update(|_, cx| {
        root.update(cx, |root, cx| root.finish_update_download(asset, cx));
    });
    root.update(cx, |root, cx| root.poll_in_app_notices(cx));
    draw_frame(&mut window);
    let notices = root.read_with(cx, |root, _| {
        root.in_app_notices
            .iter()
            .map(|notice| (notice.action, notice.severity))
            .collect::<Vec<_>>()
    });
    assert!(
        notices.contains(&(
            Some(crate::notify::NoticeAction::ReopenUpdatePrompt),
            AlertSeverity::Info
        )),
        "完成回执必须进入应用内通知并带重开入口: {notices:?}"
    );
    let action = window
        .debug_bounds("in-app-notice-action")
        .expect("通知必须渲染动作入口");
    window.simulate_click(action.center(), Modifiers::default());
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("update-prompt").is_some(),
        "通知动作必须重开更新提示"
    );
    assert!(
        window.debug_bounds("update-install").is_some(),
        "重开必须直接到达可安装阶段"
    );
    crate::update_download::reset_session();
}

/// 提示关闭后下载失败：警告通知带重试入口，重开落在失败阶段。
#[gpui::test]
fn download_failure_after_prompt_closed_notifies_and_reopens_retry(cx: &mut TestAppContext) {
    crate::update_download::reset_session();
    crate::notify::reset_in_app_notices_for_test();
    let (root, mut window, _state) = open_root(cx);
    let result = update_result();
    let asset = result.asset.clone().unwrap();
    crate::update_download::set_status_for_test(
        &asset,
        crate::update_download::DownloadStatus::Downloading {
            downloaded: 10,
            total: Some(100),
        },
    );
    window.update(|window, cx| {
        root.update(cx, |root, cx| root.on_update_available(result, window, cx));
    });
    draw_frame(&mut window);
    let remind = window.debug_bounds("update-remind").unwrap();
    window.simulate_click(remind.center(), Modifiers::default());
    draw_frame(&mut window);

    crate::update_download::set_status_for_test(
        &asset,
        crate::update_download::DownloadStatus::Failed("network down".to_owned()),
    );
    window.update(|_, cx| {
        root.update(cx, |root, cx| root.finish_update_download(asset, cx));
    });
    root.update(cx, |root, cx| root.poll_in_app_notices(cx));
    draw_frame(&mut window);
    let notices = root.read_with(cx, |root, _| {
        root.in_app_notices
            .iter()
            .map(|notice| (notice.action, notice.severity))
            .collect::<Vec<_>>()
    });
    assert!(
        notices.contains(&(
            Some(crate::notify::NoticeAction::ReopenUpdatePrompt),
            AlertSeverity::Warning
        )),
        "失败回执必须进入应用内通知并提供重试入口: {notices:?}"
    );
    let action = window
        .debug_bounds("in-app-notice-action")
        .expect("通知必须渲染动作入口");
    window.simulate_click(action.center(), Modifiers::default());
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("update-retry").is_some(),
        "重开失败下载必须提供重试"
    );
    crate::update_download::reset_session();
}
