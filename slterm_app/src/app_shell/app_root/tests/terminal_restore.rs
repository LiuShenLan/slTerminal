//! 恢复运行意图、Agent 注入与重连的端到端接线。

use slterm_agents::AgentSession;

use super::*;

fn restored_agent(source: &str, session_id: &str) -> Option<AgentSession> {
    Some(AgentSession {
        source: source.to_owned(),
        session_id: Some(session_id.to_owned()),
        session_file: None,
    })
}

fn resume_input(receiver: &Receiver<Msg>) -> Option<Vec<u8>> {
    match receiver.try_recv() {
        Ok(Msg::Input(input)) => Some(input.into_owned()),
        Ok(other) => panic!("恢复只应写入一次命令输入，实际: {other:?}"),
        Err(TryRecvError::Empty) => None,
        Err(TryRecvError::Disconnected) => panic!("恢复 worker 不应提前断开"),
    }
}

fn open_restored_agent(
    cx: &mut TestAppContext,
    resume_ai: Option<bool>,
) -> (
    tempfile::TempDir,
    Entity<AppRoot>,
    VisualTestContext,
    Rc<RefCell<LauncherState>>,
    Entity<TerminalView>,
) {
    let (temp, paths) = temp_paths();
    let snapshot = terminal_recovery_snapshot()
        .with_terminal_agent(
            terminal_id(TERMINAL_A),
            restored_agent("claude", "session-a"),
        )
        .unwrap();
    save_terminal_recovery_snapshot(&paths, &snapshot);
    let persistence = AppRootPersistence::load(&paths, None);
    let (root, window, state) =
        open_root_with_persistence_and_size_configured(cx, persistence, None, None, |launcher| {
            launcher.resume_ai = resume_ai
        });
    let terminal = terminal_entity(&root, cx, PROJECT_A, TERMINAL_A);
    (temp, root, window, state, terminal)
}

#[gpui::test]
fn terminal_restore_honors_resume_ai_and_exit_cancellation(cx: &mut TestAppContext) {
    let (_temp, _root, mut window, state, terminal) = open_restored_agent(cx, Some(false));
    window.update(|_, cx| {
        terminal.update(cx, |view, _| {
            view.feed_test_bytes(b"\x1b]133;A\x07\x1b]133;B\x07")
        });
    });
    assert!(
        matches!(
            state.borrow().sessions[&1].try_recv(),
            Err(TryRecvError::Empty)
        ),
        "resume_ai=false 必须禁止注入"
    );

    let (_temp, _root, mut window, state, terminal) = open_restored_agent(cx, None);
    window.update(|_, cx| {
        terminal.update(cx, |view, cx| view.mark_test_exited(cx));
        terminal.update(cx, |view, _| {
            view.feed_test_bytes(b"\x1b]133;A\x07\x1b]133;B\x07")
        });
    });
    assert!(
        matches!(
            state.borrow().sessions[&1].try_recv(),
            Err(TryRecvError::Empty)
        ),
        "退出后迟到的提示符不得补写旧恢复命令"
    );
}

#[gpui::test]
fn terminal_restore_timeout_is_bounded_and_single_shot(cx: &mut TestAppContext) {
    let (_temp, _root, window, state, _terminal) = open_restored_agent(cx, None);
    window
        .executor()
        .advance_clock(Duration::from_secs(10) - Duration::from_millis(1));
    window.run_until_parked();
    assert!(matches!(
        state.borrow().sessions[&1].try_recv(),
        Err(TryRecvError::Empty)
    ));
    window.executor().advance_clock(Duration::from_millis(1));
    window.run_until_parked();
    assert_eq!(
        resume_input(&state.borrow().sessions[&1]),
        Some(b"claude --resume session-a\r".to_vec())
    );
    window.executor().advance_clock(Duration::from_secs(20));
    window.run_until_parked();
    assert!(matches!(
        state.borrow().sessions[&1].try_recv(),
        Err(TryRecvError::Empty)
    ));
}

#[gpui::test]
fn local_launcher_rejects_non_unicode_shell_without_lossy_conversion(cx: &mut TestAppContext) {
    if !cfg!(windows) {
        return;
    }
    let shell = CanonicalPath::new(non_unicode_shell_path()).unwrap();

    let record = TerminalRecord::new(
        terminal_id(TERMINAL_A),
        project_id(PROJECT_A),
        path("D:/work/a"),
        shell,
        TerminalMetadata::new(None, None),
        RunIntent::Launch,
    )
    .unwrap();
    let (_root, mut window, _state) = open_root(cx);
    let registry = Rc::new(RefCell::new(
        crate::gpui_terminal::registry::TerminalRegistry::default(),
    ));

    let result = window.update(|window, cx| {
        LocalTerminalLauncher.launch(
            PanelIdAllocator::new(1).allocate().unwrap(),
            &record,
            &registry,
            window,
            cx,
        )
    });

    assert!(
        matches!(result, Err(ref error) if error.kind() == io::ErrorKind::InvalidInput),
        "非 Unicode Shell 必须在 PTY 启动前拒绝，实际: {result:?}"
    );
    let restored = window.update(|window, cx| {
        LocalTerminalLauncher.restore(
            PanelIdAllocator::new(1).allocate().unwrap(),
            &record,
            &registry,
            &path("D:/work/a"),
            window,
            cx,
        )
    });
    restored.read_with(cx, |terminal, _| {
        assert!(terminal.worker_is_retired(), "非法恢复元数据不得启动 PTY");
        assert!(!terminal.is_exited(), "启动失败不得被伪装成 Exited");
    });
}

/// 首帧汇总提示受影响项目数：根缺失不能静默变空。
#[gpui::test]
fn missing_project_root_is_reported_in_first_frame_summary(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_a = temp_project_dir(&temp, "gone");
    let mut snapshot = ProjectSnapshot::default();
    snapshot
        .edit_registry(|registry| {
            registry.add_project(
                project_id(PROJECT_A),
                CanonicalPath::new(project_a.clone()).unwrap(),
            )
        })
        .unwrap();

    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    save_terminal_recovery_snapshot(&paths, &snapshot);
    std::fs::remove_dir_all(&project_a).unwrap();

    let persistence = AppRootPersistence::load_for_production(&paths, None, None, None);
    assert_eq!(persistence.domain_recovery_failure(), None);
    let (root, mut window, _state) = open_root_with_persistence(cx, persistence);
    window.run_until_parked();
    window.update(|_, cx| {
        root.update(cx, |root, cx| root.poll_in_app_notices(cx));
    });
    draw_frame(&mut window);

    let language = cx.update(|cx| cx.global::<crate::app_shell::config::Settings>().language);
    let expected = language.format(
        crate::i18n::Message::NotifyProjectRootsUnavailable,
        &[("count", "1")],
    );
    assert!(
        root.read_with(cx, |root, _| {
            root.in_app_notices
                .iter()
                .any(|notice| notice.text == expected)
        }),
        "首帧必须汇总非就绪项目根数量"
    );
    assert!(
        window.debug_bounds("in-app-notice").is_some(),
        "汇总提示必须真实渲染"
    );
}

#[cfg(all(test, feature = "gpui-test-support"))]
fn non_unicode_shell_path() -> std::path::PathBuf {
    use std::os::windows::ffi::{OsStrExt as _, OsStringExt as _};
    let mut wide = std::ffi::OsString::from("C:/slterm-test-non-unicode-shell/")
        .encode_wide()
        .collect::<Vec<_>>();
    wide.push(0xd800);
    wide.extend(std::ffi::OsString::from(".exe").encode_wide());
    std::ffi::OsString::from_wide(&wide).into()
}
