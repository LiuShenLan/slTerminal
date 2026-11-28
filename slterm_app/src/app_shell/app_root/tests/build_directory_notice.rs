//! 构建目录项目的启动提示：打开、保留与移除决定。

use super::*;

/// 应用目录项目必须显式决定；保留不改变项目事实。
#[gpui::test]
fn application_directory_project_notice_opens_and_keep_preserves_project(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let release = temp.path().join("target/release");
    std::fs::create_dir_all(&release).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, release.to_str().unwrap());
    let release = dunce::canonicalize(&release).unwrap();

    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.open_build_directory_notice_at(&release, window, cx)
        })
        .unwrap();
    });
    draw_frame(&mut window);

    assert!(window.debug_bounds("build-directory-notice").is_some());
    let keep = window
        .debug_bounds("build-directory-keep")
        .expect("保留按钮必须渲染");
    window.simulate_mouse_down(keep.center(), MouseButton::Left, Modifiers::default());
    window.simulate_mouse_up(keep.center(), MouseButton::Left, Modifiers::default());
    draw_frame(&mut window);

    assert!(window.debug_bounds("build-directory-notice").is_none());
    assert_eq!(
        root.read_with(cx, |root, _| root.snapshot().registry().projects().len()),
        1
    );
}

/// 移除按钮复用项目关闭链，项目事实与提示同时消失。
#[gpui::test]
fn application_directory_project_notice_remove_uses_project_close_chain(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let release = temp.path().join("target/release");
    std::fs::create_dir_all(&release).unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
    let _runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
    let persistence =
        AppRootPersistence::load_with_previous_run(&paths, Some(_runtime.client()), None);
    let (root, mut window, _) = open_root_with_persistence(cx, persistence);
    add_project(&root, &mut window, PROJECT_A, release.to_str().unwrap());
    let release = dunce::canonicalize(&release).unwrap();

    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.open_build_directory_notice_at(&release, window, cx)
        })
        .unwrap();
    });
    draw_frame(&mut window);
    let remove = window
        .debug_bounds("build-directory-remove")
        .expect("移除按钮必须渲染");
    window.simulate_mouse_down(remove.center(), MouseButton::Left, Modifiers::default());
    window.simulate_mouse_up(remove.center(), MouseButton::Left, Modifiers::default());
    for _ in 0..200 {
        draw_frame(&mut window);
        if root.read_with(cx, |root, _| {
            root.snapshot().registry().projects().is_empty()
        }) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    assert!(
        root.read_with(cx, |root, _| root
            .snapshot()
            .registry()
            .projects()
            .is_empty()),
        "移除必须落定项目关闭"
    );
    assert!(window.debug_bounds("build-directory-notice").is_none());
}
