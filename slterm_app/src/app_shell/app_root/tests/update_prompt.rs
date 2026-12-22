//! 更新提示：检查结果经壳事件进入前台，提示只消费封闭结果。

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
    root_update(&mut window, &root, |root, window, cx| {
        root.on_update_available(result, window, cx);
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
        park_both(&mut window, cx);
    }
    assert!(
        !crate::update_check::should_prompt("9.9.9"),
        "跳过版本后不得再次提示"
    );
}

/// 更新预约必须经统一关闭守卫：脏 Document 先取得决定，关闭未完成不得确认。
#[gpui::test]
fn update_install_waits_for_close_guard_on_dirty_document(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("note.txt");
    std::fs::write(&source, "old").unwrap();
    std::fs::create_dir_all(temp.path().join("updates")).unwrap();
    let (root, mut window, _state) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, temp.path());
    super::documents::open_document(
        &root,
        &mut window,
        PROJECT_A,
        GROUP_A,
        CanonicalPath::new(&source).unwrap(),
    );
    let editor = project_editor(&root, cx, PROJECT_A);
    insert_editor_text(&editor, &mut window, "local ");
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

    let _ = root_update(&mut window, &root, |root, window, cx| {
        root.cancel_close_decision(window, cx)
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
    root_update(&mut window, &root, |root, window, cx| {
        root.on_update_available(result, window, cx)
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
    root_update(&mut window, &root, |root, window, cx| {
        root.on_update_available(result, window, cx)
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
