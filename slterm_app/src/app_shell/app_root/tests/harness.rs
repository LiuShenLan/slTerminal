//! 共享窗口测试脚手架：真实窗口根、历史视图入口与左键命中。

use super::*;

pub(super) fn temp_paths() -> (tempfile::TempDir, AppPaths) {
    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    (temp, paths)
}

pub(super) fn root_update<R>(
    window: &mut VisualTestContext,
    root: &Entity<AppRoot>,
    update: impl FnOnce(&mut AppRoot, &mut Window, &mut gpui::Context<'_, AppRoot>) -> R,
) -> R {
    window.update(|window, cx| root.update(cx, |root, cx| update(root, window, cx)))
}

pub(super) fn load_persistent_root(
    cx: &mut TestAppContext,
    paths: &AppPaths,
) -> (
    Entity<AppRoot>,
    VisualTestContext,
    Rc<RefCell<LauncherState>>,
    WorkspaceWriterRuntime,
) {
    let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
    let runtime = WorkspaceWriterRuntime::start_at(paths, events).unwrap();
    let persistence =
        AppRootPersistence::load_with_previous_run(paths, Some(runtime.client()), None);
    let (root, window, state) = open_root_with_persistence(cx, persistence);
    (root, window, state, runtime)
}

pub(super) fn open_persisted_root(
    cx: &mut TestAppContext,
    paths: &AppPaths,
) -> (
    Entity<AppRoot>,
    VisualTestContext,
    Rc<RefCell<LauncherState>>,
) {
    let persistence = AppRootPersistence::load(paths, None);
    open_root_with_persistence(cx, persistence)
}

pub(super) fn open_root_with_writer(
    cx: &mut TestAppContext,
    paths: &AppPaths,
) -> (
    Entity<AppRoot>,
    VisualTestContext,
    Rc<RefCell<LauncherState>>,
    WorkspaceWriter,
) {
    let writer = WorkspaceWriter::start(paths.clone()).unwrap();
    let persistence = AppRootPersistence::load(paths, Some(writer.client()));
    let (root, window, state) = open_root_with_persistence(cx, persistence);
    (root, window, state, writer)
}

pub(super) fn replace_markdown_source_in_window(
    markdown: &Entity<crate::app_shell::markdown::MarkdownView>,
    window: &mut Window,
    cx: &mut App,
    range: Option<std::ops::Range<usize>>,
    text: &str,
) {
    let source = markdown.read(cx).source_for_test();
    replace_editor_range_in_window(&source, window, cx, range, text);
}

pub(super) fn replace_markdown_source(
    markdown: &Entity<crate::app_shell::markdown::MarkdownView>,
    window: &mut VisualTestContext,
    range: Option<std::ops::Range<usize>>,
    text: &str,
) {
    window
        .update(|window, cx| replace_markdown_source_in_window(markdown, window, cx, range, text));
}

pub(super) fn entity_update<T: 'static, R>(
    window: &mut VisualTestContext,
    entity: &Entity<T>,
    update: impl FnOnce(&mut T, &mut Window, &mut gpui::Context<'_, T>) -> R,
) -> R {
    window.update(|window, cx| entity.update(cx, |entity, cx| update(entity, window, cx)))
}

pub(super) fn replace_editor_range_in_window(
    editor: &Entity<crate::app_shell::text_view::DocumentTextView>,
    window: &mut Window,
    cx: &mut App,
    range: Option<std::ops::Range<usize>>,
    text: &str,
) {
    editor.update(cx, |view, cx| {
        gpui::EntityInputHandler::replace_text_in_range(view, range, text, window, cx);
    });
}

pub(super) fn replace_editor_text_in_window(
    editor: &Entity<crate::app_shell::text_view::DocumentTextView>,
    window: &mut Window,
    cx: &mut App,
    text: &str,
) {
    let length = editor.read(cx).input_text_for_test().len();
    replace_editor_range_in_window(editor, window, cx, Some(0..length), text);
}

pub(super) fn insert_editor_text_in_window(
    editor: &Entity<crate::app_shell::text_view::DocumentTextView>,
    window: &mut Window,
    cx: &mut App,
    text: &str,
) {
    replace_editor_range_in_window(editor, window, cx, None, text);
}

pub(super) fn replace_editor_range(
    editor: &Entity<crate::app_shell::text_view::DocumentTextView>,
    window: &mut VisualTestContext,
    range: Option<std::ops::Range<usize>>,
    text: &str,
) {
    window.update(|window, cx| replace_editor_range_in_window(editor, window, cx, range, text));
}

pub(super) fn replace_editor_text(
    editor: &Entity<crate::app_shell::text_view::DocumentTextView>,
    window: &mut VisualTestContext,
    text: &str,
) {
    window.update(|window, cx| replace_editor_text_in_window(editor, window, cx, text));
}

pub(super) fn insert_editor_text(
    editor: &Entity<crate::app_shell::text_view::DocumentTextView>,
    window: &mut VisualTestContext,
    text: &str,
) {
    window.update(|window, cx| insert_editor_text_in_window(editor, window, cx, text));
}

pub(super) fn terminal_entity_in(
    root: &AppRoot,
    cx: &App,
    project: &str,
    terminal: &str,
) -> Entity<TerminalView> {
    root.terminal_panel(project_id(project), terminal_id(terminal), cx)
        .unwrap()
        .1
}

pub(super) fn terminal_entity<C: gpui::AppContext>(
    root: &Entity<AppRoot>,
    cx: &C,
    project: &str,
    terminal: &str,
) -> Entity<TerminalView> {
    root.read_with(cx, |root, cx| {
        terminal_entity_in(root, cx, project, terminal)
    })
}

pub(super) fn terminal_has_live_worker_in(
    root: &AppRoot,
    cx: &App,
    project: &str,
    terminal: &str,
) -> bool {
    terminal_entity_in(root, cx, project, terminal)
        .read(cx)
        .has_live_worker()
}

pub(super) fn project_editor_in(
    root: &AppRoot,
    project: &str,
    cx: &gpui::App,
) -> Entity<crate::app_shell::text_view::DocumentTextView> {
    root.projects[&project_id(project)]
        .read(cx)
        .panels
        .values()
        .find_map(|panel| panel.editor().cloned())
        .unwrap()
}

pub(super) fn project_editor(
    root: &Entity<AppRoot>,
    cx: &TestAppContext,
    project: &str,
) -> Entity<crate::app_shell::text_view::DocumentTextView> {
    root.read_with(cx, |root, cx| project_editor_in(root, project, cx))
}

pub(super) fn double_click(window: &mut VisualTestContext, position: gpui::Point<gpui::Pixels>) {
    window.simulate_event(gpui::MouseDownEvent {
        position,
        modifiers: Modifiers::default(),
        button: MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    window.simulate_event(gpui::MouseUpEvent {
        position,
        modifiers: Modifiers::default(),
        button: MouseButton::Left,
        click_count: 2,
    });
}

pub(super) fn panel_view(
    root: &Entity<AppRoot>,
    cx: &TestAppContext,
    panel_id: PanelId,
) -> ViewKey {
    root.read_with(cx, |root, cx| {
        let project_id = root.snapshot().registry().active().unwrap();
        root.projects[&project_id].read(cx).panels[&panel_id]
            .view_key
            .clone()
    })
}

pub(super) fn project_root(
    root: &Entity<AppRoot>,
    cx: &TestAppContext,
    id: ProjectId,
) -> CanonicalPath {
    root.read_with(cx, |root, _| {
        root.snapshot()
            .registry()
            .project(id)
            .expect("项目必须存在")
            .root()
            .clone()
    })
}

pub(super) fn language_text(cx: &TestAppContext, message: crate::i18n::Message) -> String {
    cx.update(|cx| {
        cx.global::<crate::app_shell::config::Settings>()
            .language
            .text(message)
            .to_owned()
    })
}

pub(super) fn has_notice(
    root: &Entity<AppRoot>,
    cx: &TestAppContext,
    message: crate::i18n::Message,
) -> bool {
    let expected = language_text(cx, message);
    root.read_with(cx, |root, _| {
        root.in_app_notices
            .iter()
            .any(|notice| notice.text == expected)
    })
}

pub(super) fn clear_notices(root: &Entity<AppRoot>, cx: &mut TestAppContext) {
    crate::notify::reset_in_app_notices_for_test();
    root.update(cx, |root, cx| {
        root.in_app_notices.clear();
        cx.notify();
    });
}

pub(super) fn pump(window: &mut VisualTestContext, cx: &TestAppContext) {
    for _ in 0..8 {
        window.run_until_parked();
        cx.run_until_parked();
    }
    draw_frame(window);
}

pub(super) fn terminal_view(project: &str, terminal: &str) -> ViewKey {
    ViewKey::Terminal {
        project_id: project_id(project),
        terminal_id: terminal_id(terminal),
    }
}

pub(super) fn canonical(path: impl AsRef<std::path::Path>) -> CanonicalPath {
    CanonicalPath::new(dunce::canonicalize(path.as_ref()).unwrap()).unwrap()
}

/// 注入目录选择端口并保留真实项目路径解析：重定位生产入口专用。
pub(super) fn open_root_with_windows(
    cx: &mut TestAppContext,
    persistence: AppRootPersistence,
    windows: std::sync::Arc<dyn crate::platform::windows_integration::WindowsIntegration>,
) -> (Entity<AppRoot>, VisualTestContext) {
    let (root, window, _) = open_root_configured(
        cx,
        persistence,
        None,
        None,
        |_| {},
        RootTestPorts {
            windows,
            project_paths: Arc::new(crate::platform::project_paths::SystemProjectPathResolver),
            mark_agent_files_config_loaded: false,
        },
    );
    (root, window)
}

pub(super) fn open_agent_history(
    root: &Entity<AppRoot>,
    window: &mut VisualTestContext,
    cx: &TestAppContext,
) -> Entity<super::super::side_view::SideView> {
    let _ = root_update(window, root, |root, window, cx| {
        root.activate_side_view(SideViewId::AgentHistory, window, cx)
    });
    window.run_until_parked();
    draw_frame(window);
    window.run_until_parked();
    root.read_with(cx, |root, _| {
        root.side_views
            .instance(SideViewId::AgentHistory)
            .cloned()
            .unwrap()
    })
}

/// 隔离对话框按真实左键命中控件，覆盖按钮路由而不是直达处理器。
pub(super) fn click_selector(window: &mut VisualTestContext, selector: &'static str) {
    draw_frame(window);
    let bounds = window
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("缺少界面元素 {selector}"));
    window.simulate_click(bounds.center(), Modifiers::default());
    draw_frame(window);
}

pub(super) fn group_selector(id: &str) -> &'static str {
    Box::leak(format!("app-root-group-{id}").into_boxed_str())
}

pub(super) fn terminal_selector(id: &str) -> &'static str {
    Box::leak(format!("app-root-terminal-{id}").into_boxed_str())
}
