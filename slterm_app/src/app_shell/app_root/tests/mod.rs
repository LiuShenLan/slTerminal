//! AppRoot 的虚拟窗口所有权测试；所有终端均使用无真实 PTY 的会话。

mod agent_files_invariants;
mod agent_roots_ui;
mod close;
mod close_failure;
mod close_invariants;
mod commit_invariants;
mod commit_support;
mod diff;
mod document_lifecycle_invariants;
mod documents;
mod file_tree_actions;
mod handover;
mod harness;
mod layout;
use harness::*;
mod agent_files_support;
mod gitshow;
mod nav_support;
mod plan_balance_ui;
mod project_support;
mod relocation;
mod settings_hooks_pending;
mod settings_modal_layers;
mod settings_pages;
mod settings_support;
mod shell_invariants;
mod sidebar_nav_invariants;
mod tabs;
mod terminal_restore;
mod update_prompt;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io;
use std::rc::Rc;
use std::str::FromStr;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::Duration;

use gpui::{
    App, AppContext as _, Entity, EntityId, Modifiers, MouseButton, TestAppContext,
    VisualTestContext, Window,
};
use gpui_component::Root;
use slterm_path::{AppPaths, CanonicalPath};
use slterm_split::SplitTree;
use slterm_terminal::event_loop::Msg;
use slterm_workspace::{
    AddProjectOutcome, LogicalSize, NewTerminalSpec, PanelGroupId, PanelId, PanelIdAllocator,
    ProjectId, ProjectSnapshot, RunIntent, SideViewId, TerminalId, TerminalMetadata,
    TerminalRecord, ViewKey,
};

use crate::app_shell::global_close::GlobalCloseClient;
use crate::app_shell::{SingleInstanceCleanup, SltermShellEvent, WorkspaceWriterRuntime};
use crate::gpui_terminal::PaneId;
use crate::gpui_terminal::session;
use crate::gpui_terminal::view::{TerminalLaunch, TerminalView};
use crate::persistence::workspace::WorkspaceDatabase;
use crate::persistence::workspace_writer::WorkspaceWriter;

use super::command_registry::{
    CommandId, CommandOutcome, CommandParameters, CommandSource, CommandTarget,
};
use super::commands::{AppRootError, LocalTerminalLauncher};
use super::focus_manager::FocusError;
use super::side_view::AppRootPersistence;
use super::{AppRoot, AppRootPorts, CloseRequestResult, TerminalPanelLauncher};

const PROJECT_A: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a";
const PROJECT_B: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2b";
const GROUP_A: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0a2a";
const GROUP_B: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0a2b";
const GROUP_C: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0a2c";
const TERMINAL_A: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0b2a";
const TERMINAL_B: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0b2b";
const TERMINAL_C: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0b2c";

fn project_id(text: &str) -> ProjectId {
    ProjectId::from_str(text).unwrap()
}

fn terminal_id(text: &str) -> TerminalId {
    TerminalId::from_str(text).unwrap()
}

fn group_id(text: &str) -> PanelGroupId {
    PanelGroupId::from_str(text).unwrap()
}

fn path(text: impl AsRef<std::path::Path>) -> CanonicalPath {
    CanonicalPath::new(text.as_ref().to_path_buf()).unwrap()
}

fn terminal_spec(project: &str, group: &str, terminal: &str) -> NewTerminalSpec {
    NewTerminalSpec {
        project_id: project_id(project),
        terminal_id: terminal_id(terminal),
        target_group: group_id(group),
        shell: path("C:/Program Files/PowerShell/7/pwsh.exe"),
        cwd: None,
        cwd_root_grant: None,
        custom_title: None,
    }
}

#[derive(Default)]
struct LauncherState {
    attempts: usize,
    fail_next: bool,
    resume_ai: Option<bool>,
    sessions: BTreeMap<u64, Receiver<Msg>>,
}

struct TestProjectPaths;

impl crate::platform::project_paths::ProjectPathResolver for TestProjectPaths {
    fn resolve(&self, path: &CanonicalPath) -> io::Result<CanonicalPath> {
        Ok(path.clone())
    }
}

struct FakeLauncher {
    state: Rc<RefCell<LauncherState>>,
}

impl TerminalPanelLauncher for FakeLauncher {
    fn launch(
        &mut self,
        panel_id: PanelId,
        record: &slterm_workspace::TerminalRecord,
        terminals: &Rc<RefCell<crate::gpui_terminal::registry::TerminalRegistry>>,
        window: &mut Window,
        cx: &mut App,
    ) -> io::Result<Entity<TerminalView>> {
        self.state.borrow_mut().attempts += 1;
        if self.state.borrow_mut().fail_next {
            self.state.borrow_mut().fail_next = false;
            return Err(io::Error::new(io::ErrorKind::NotFound, "测试启动失败"));
        }
        let launch = TerminalLaunch::Local {
            cwd: None,
            shell: Some(slterm_terminal::tty::Shell::new(
                "slterm-test-missing-shell-executable".into(),
                Vec::new(),
            )),
            shell_name: None,
            explicit_command: false,
        };
        let terminal = cx.new(|cx| {
            TerminalView::restore_error(
                PaneId(panel_id.sequence()),
                (80, 24),
                launch,
                "测试禁用真实 PTY".to_owned(),
                window,
                cx,
            )
        });
        let (test_session, receiver) = session::test_session();
        terminal.update(cx, |view, _| {
            view.install_test_worker(terminals, record.id(), test_session)
        });
        self.state
            .borrow_mut()
            .sessions
            .insert(panel_id.sequence(), receiver);
        Ok(terminal)
    }

    fn reconnect(
        &mut self,
        panel_id: PanelId,
        _record: &slterm_workspace::TerminalRecord,
        _recovery_root: &CanonicalPath,
        terminal: Option<crate::gpui_terminal::session::SharedTerminal>,
        _startup: super::commands::ReconnectStartup,
    ) -> io::Result<super::commands::ReconnectLaunch> {
        self.state.borrow_mut().attempts += 1;
        if std::mem::replace(&mut self.state.borrow_mut().fail_next, false) {
            return Err(io::Error::new(io::ErrorKind::NotFound, "测试重连失败"));
        }
        let (session, receiver, events) = session::test_reconnect_session(terminal);
        self.state
            .borrow_mut()
            .sessions
            .insert(panel_id.sequence(), receiver);
        Ok(super::commands::ReconnectLaunch {
            session,
            events,
            shell_program: None,
            cwd_fallback: false,
        })
    }

    fn restore(
        &mut self,
        panel_id: PanelId,
        record: &slterm_workspace::TerminalRecord,
        terminals: &Rc<RefCell<crate::gpui_terminal::registry::TerminalRegistry>>,
        _recovery_root: &CanonicalPath,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<TerminalView> {
        let launch = TerminalLaunch::Local {
            cwd: None,
            shell: Some(slterm_terminal::tty::Shell::new(
                "slterm-test-missing-shell-executable".into(),
                Vec::new(),
            )),
            shell_name: None,
            explicit_command: false,
        };
        let pane_id = PaneId(panel_id.sequence());
        if record.run_intent() == RunIntent::Exited {
            return cx
                .new(|cx| TerminalView::restore_exited(pane_id, (80, 24), launch, window, cx));
        }

        self.state.borrow_mut().attempts += 1;
        let fail = std::mem::replace(&mut self.state.borrow_mut().fail_next, false);
        let terminal = cx.new(|cx| {
            TerminalView::restore_error(
                pane_id,
                (80, 24),
                launch,
                "测试禁用真实 PTY".to_owned(),
                window,
                cx,
            )
        });
        if !fail {
            let (test_session, receiver) = session::test_session();
            terminal.update(cx, |view, _| {
                view.install_test_worker(terminals, record.id(), test_session)
            });
            self.state
                .borrow_mut()
                .sessions
                .insert(panel_id.sequence(), receiver);
        }
        terminal
    }
}

#[test]
fn fake_launcher_source_cannot_prepare_a_real_pty() {
    let source = include_str!("mod.rs").replace("\r\n", "\n");
    let start = source
        .find("impl TerminalPanelLauncher for FakeLauncher")
        .unwrap();
    let end = start
        + source[start..]
            .find("\n#[test]\nfn fake_launcher_source_cannot_prepare_a_real_pty")
            .unwrap();
    let launcher = &source[start..end];
    for forbidden in ["TerminalView::new(", "TerminalView::restore_launch("] {
        assert!(
            !launcher.contains(forbidden),
            "AppRoot 测试启动器不得经 {forbidden} 调用 prepare(spawn=true)"
        );
    }
}

fn open_root(
    cx: &mut TestAppContext,
) -> (
    Entity<AppRoot>,
    VisualTestContext,
    Rc<RefCell<LauncherState>>,
) {
    open_root_with_persistence(cx, AppRootPersistence::empty(None))
}

fn open_root_with_persistence(
    cx: &mut TestAppContext,
    persistence: AppRootPersistence,
) -> (
    Entity<AppRoot>,
    VisualTestContext,
    Rc<RefCell<LauncherState>>,
) {
    open_root_with_persistence_and_size(cx, persistence, None)
}

fn open_root_with_persistence_and_global(
    cx: &mut TestAppContext,
    persistence: AppRootPersistence,
    global_close: GlobalCloseClient,
) -> (
    Entity<AppRoot>,
    VisualTestContext,
    Rc<RefCell<LauncherState>>,
) {
    open_root_with_persistence_and_size_configured(
        cx,
        persistence,
        None,
        Some(global_close),
        |_| {},
    )
}

fn open_root_with_persistence_and_size(
    cx: &mut TestAppContext,
    persistence: AppRootPersistence,
    window_size: Option<gpui::Size<gpui::Pixels>>,
) -> (
    Entity<AppRoot>,
    VisualTestContext,
    Rc<RefCell<LauncherState>>,
) {
    open_root_with_persistence_and_size_configured(cx, persistence, window_size, None, |_| {})
}

struct RootTestPorts {
    windows: Arc<dyn crate::platform::windows_integration::WindowsIntegration>,
    project_paths: Arc<dyn crate::platform::project_paths::ProjectPathResolver>,
    mark_agent_files_config_loaded: bool,
}

fn open_root_with_persistence_and_size_configured(
    cx: &mut TestAppContext,
    persistence: AppRootPersistence,
    window_size: Option<gpui::Size<gpui::Pixels>>,
    global_close: Option<GlobalCloseClient>,
    configure: impl FnOnce(&mut LauncherState),
) -> (
    Entity<AppRoot>,
    VisualTestContext,
    Rc<RefCell<LauncherState>>,
) {
    open_root_configured(
        cx,
        persistence,
        window_size,
        global_close,
        configure,
        RootTestPorts {
            windows: Arc::new(
                crate::platform::windows_integration::FakeWindowsIntegration::default(),
            ),
            project_paths: Arc::new(TestProjectPaths),
            mark_agent_files_config_loaded: true,
        },
    )
}

fn open_root_configured(
    cx: &mut TestAppContext,
    persistence: AppRootPersistence,
    window_size: Option<gpui::Size<gpui::Pixels>>,
    global_close: Option<GlobalCloseClient>,
    configure: impl FnOnce(&mut LauncherState),
    ports: RootTestPorts,
) -> (
    Entity<AppRoot>,
    VisualTestContext,
    Rc<RefCell<LauncherState>>,
) {
    cx.update(|cx| {
        gpui_component::init(cx);
        // 每个测试实例独立：进程级通知存储不得把前一用例的通知带进新窗口。
        crate::notify::reset_in_app_notices_for_test();
        cx.set_global(crate::app_shell::config::Settings::default());
        crate::app_shell::theme::apply_dark_theme(cx);
        super::keymap::register(cx);
        crate::app_shell::text_view::init(cx);
    });
    let state = Rc::new(RefCell::new(LauncherState::default()));
    configure(&mut state.borrow_mut());
    if let Some(resume_ai) = state.borrow().resume_ai {
        cx.update(|cx| {
            cx.set_global(crate::app_shell::config::Settings {
                resume_ai,
                ..crate::app_shell::config::Settings::default()
            });
        });
    }
    let launcher = FakeLauncher {
        state: Rc::clone(&state),
    };
    let mut slot = None;
    let window_size =
        window_size.unwrap_or_else(|| cx.update(|cx| gpui::Bounds::maximized(None, cx).size));
    let window = cx.open_window(window_size, |window, cx| {
        let root = cx.new(|cx| {
            let mut root = AppRoot::with_launcher(
                PanelIdAllocator::new(1),
                path("C:/Program Files/PowerShell/7/pwsh.exe"),
                Box::new(launcher),
                persistence,
                global_close,
                AppRootPorts {
                    windows: ports.windows,
                    hooks_exit: None,
                },
                slterm_settings::RawSettings::default(),
                cx,
            );
            // 测试根默认禁用真实 Agent 目录与设置加载；专用用例显式注入临时根。
            root.replace_agent_global_dirs_for_test(Vec::new());
            if ports.mark_agent_files_config_loaded {
                root.mark_agent_files_config_loaded_for_test();
            }
            root.project_paths = ports.project_paths;
            root
        });
        let close_root = root.downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            close_root
                .update(cx, |root, cx| {
                    matches!(
                        root.request_close(window, cx),
                        CloseRequestResult::Completed
                    )
                })
                .unwrap_or(true)
        });
        root.update(cx, |root, cx| {
            root.observe_focus(window, cx);
            root.restore_active_project(window, cx);
        });
        slot = Some(root.clone());
        Root::new(root, window, cx)
    });
    let window = VisualTestContext::from_window(window.into(), cx);
    (slot.unwrap(), window, state)
}

fn draw_frame(window: &mut VisualTestContext) {
    window.run_until_parked();
    window.refresh().unwrap();
    window.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
}

fn add_project(
    root: &Entity<AppRoot>,
    window: &mut VisualTestContext,
    id: &str,
    root_path: impl AsRef<std::path::Path>,
) -> AddProjectOutcome {
    let result = root_update(window, root, |root, window, cx| {
        root.add_project(project_id(id), path(root_path), window, cx)
    });
    assert!(result.is_ok(), "添加项目失败: {result:?}");
    result.unwrap()
}

fn open_generated_project(
    root: &Entity<AppRoot>,
    window: &mut VisualTestContext,
    root_path: impl AsRef<std::path::Path>,
) -> ProjectId {
    let result = root_update(window, root, |root, window, cx| {
        root.open_project(path(root_path), window, cx)
    });
    assert!(result.is_ok(), "打开项目失败: {result:?}");
    result.unwrap()
}

fn activate_project(root: &Entity<AppRoot>, window: &mut VisualTestContext, id: &str) {
    let result = root_update(window, root, |root, window, cx| {
        root.activate_project(project_id(id), window, cx)
    });
    assert!(result.is_ok(), "切换项目失败: {result:?}");
}

fn new_terminal(
    root: &Entity<AppRoot>,
    window: &mut VisualTestContext,
    project: &str,
    group: &str,
    terminal: &str,
) -> PanelId {
    let result = root_update(window, root, |root, window, cx| {
        root.new_terminal_with_identity(terminal_spec(project, group, terminal), window, cx)
    });
    assert!(result.is_ok(), "新建终端失败: {result:?}");
    result.unwrap()
}

fn new_generated_terminal(root: &Entity<AppRoot>, window: &mut VisualTestContext) -> PanelId {
    let result = root_update(window, root, |root, window, cx| {
        root.new_terminal(path("C:/Program Files/PowerShell/7/pwsh.exe"), window, cx)
    });
    assert!(result.is_ok(), "生产新建终端失败: {result:?}");
    result.unwrap()
}

fn split_generated_terminal(root: &Entity<AppRoot>, window: &mut VisualTestContext) -> PanelId {
    let result = root_update(window, root, |root, window, cx| {
        root.execute_command(
            CommandId::SplitDown,
            CommandSource::Application,
            CommandTarget::Focused,
            Some(CommandParameters::Split {
                ratio: 0.5,
                viewport: LogicalSize::new(1200.0, 800.0),
                shell: path("C:/Program Files/PowerShell/7/pwsh.exe"),
            }),
            window,
            cx,
        )
    });
    assert!(result.is_ok(), "生产拆分终端失败: {result:?}");
    let CommandOutcome::TerminalPanel(panel_id) = result.unwrap() else {
        unreachable!("拆分命令必须返回面板身份");
    };
    panel_id
}

fn panel_entity(
    root: &Entity<AppRoot>,
    cx: &TestAppContext,
    project: &str,
    terminal: &str,
) -> (PanelId, EntityId, gpui::WeakEntity<TerminalView>) {
    root.read_with(cx, |root, cx| {
        let (panel, entity) = root
            .terminal_panel(project_id(project), terminal_id(terminal), cx)
            .unwrap();
        (panel, entity.entity_id(), entity.downgrade())
    })
}

fn terminal_recovery_snapshot() -> ProjectSnapshot {
    let mut snapshot = ProjectSnapshot::default();
    snapshot
        .edit_registry(|registry| registry.add_project(project_id(PROJECT_A), path("D:/work/a")))
        .unwrap();
    let (next, _) = snapshot
        .with_new_terminal(terminal_spec(PROJECT_A, GROUP_A, TERMINAL_A))
        .unwrap();
    snapshot = next;
    let (next, _) = snapshot
        .with_new_terminal(terminal_spec(PROJECT_A, GROUP_A, TERMINAL_C))
        .unwrap();
    snapshot = next;
    snapshot = snapshot
        .with_terminal_run_intent(terminal_id(TERMINAL_C), RunIntent::Exited)
        .unwrap();
    snapshot
        .edit_registry(|registry| registry.add_project(project_id(PROJECT_B), path("D:/work/b")))
        .unwrap();
    let (next, _) = snapshot
        .with_new_terminal(terminal_spec(PROJECT_B, GROUP_B, TERMINAL_B))
        .unwrap();
    snapshot = next;
    snapshot
        .edit_registry(|registry| registry.activate_project(project_id(PROJECT_A)))
        .unwrap();
    snapshot
}

fn save_terminal_recovery_snapshot(paths: &AppPaths, snapshot: &ProjectSnapshot) {
    let mut store = WorkspaceDatabase::open(paths).unwrap();
    store.save_project_snapshot(snapshot).unwrap();
}

#[gpui::test]
fn project_recovery_failure_blocks_snapshot_overwrite(cx: &mut TestAppContext) {
    let (_temp, paths) = temp_paths();
    let mut original = ProjectSnapshot::default();
    original
        .edit_registry(|registry| registry.add_project(project_id(PROJECT_A), path("D:/work/a")))
        .unwrap();
    save_terminal_recovery_snapshot(&paths, &original);
    let raw = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
    let valid_layout = raw.query_row(
        "SELECT layout_json FROM project_layouts WHERE project_id = ?1",
        [PROJECT_A],
        |row| row.get::<_, String>(0),
    );
    let valid_layout = valid_layout.unwrap();
    raw.execute(
        "UPDATE project_layouts SET layout_json = 'not-json' WHERE project_id = ?1",
        [PROJECT_A],
    )
    .unwrap();
    let writer = WorkspaceWriter::start(paths.clone()).unwrap();
    let persistence = AppRootPersistence::load(&paths, Some(writer.client()));
    assert!(persistence.project_snapshot_recovery_failed());
    raw.execute(
        "UPDATE project_layouts SET layout_json = ?2 WHERE project_id = ?1",
        rusqlite::params![PROJECT_A, valid_layout],
    )
    .unwrap();
    let (root, mut window, _) = open_root_with_persistence(cx, persistence);

    open_generated_project(&root, &mut window, "D:/work/b");
    writer.flush().unwrap();
    let mut store = WorkspaceDatabase::open(&paths).unwrap();
    assert_eq!(
        store.load_project_snapshot().unwrap(),
        original,
        "恢复失败后的编辑不得覆盖原项目"
    );
    let weak = root.downgrade();
    window.update(|window, _| window.remove_window());
    drop(root);
    cx.run_until_parked();
    cx.update(|_| {});
    weak.assert_released();
    writer.shutdown().unwrap();
    assert_eq!(store.load_project_snapshot().unwrap(), original);
}

#[gpui::test]
fn terminal_restore_failure_retains_panel_without_duplicate(cx: &mut TestAppContext) {
    let (_temp, paths) = temp_paths();
    let snapshot = terminal_recovery_snapshot();
    save_terminal_recovery_snapshot(&paths, &snapshot);
    let writer = WorkspaceWriter::start(paths.clone()).unwrap();
    let persistence = AppRootPersistence::load(&paths, Some(writer.client()));
    let (root, mut window, state) =
        open_root_with_persistence_and_size_configured(cx, persistence, None, None, |launcher| {
            launcher.fail_next = true
        });

    assert_eq!(state.borrow().attempts, 1);
    root.read_with(cx, |root, cx| {
        assert_eq!(root.snapshot(), &snapshot);
        assert_eq!(root.panel_count(project_id(PROJECT_A), cx), 2);
        let failed = root
            .terminal_panel(project_id(PROJECT_A), terminal_id(TERMINAL_A), cx)
            .unwrap()
            .1;
        assert!(failed.read(cx).worker_is_retired());
        assert!(failed.read(cx).has_error(), "恢复失败必须保留错误状态");
    });
    root_update(&mut window, &root, |root, window, cx| {
        root.activate_terminal(terminal_id(TERMINAL_A), window, cx)
            .unwrap();
    });
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("slterm-terminal-error").is_some(),
        "恢复错误区域必须实际呈现"
    );
    root_update(&mut window, &root, |root, window, cx| {
        root.restore_active_project(window, cx)
    });
    assert_eq!(state.borrow().attempts, 1, "失败面板不得被重复恢复");
    let expected = root.read_with(cx, |root, _| root.snapshot().clone());
    writer.flush().unwrap();
    let mut store = WorkspaceDatabase::open(&paths).unwrap();
    assert_eq!(store.load_project_snapshot().unwrap(), expected);
}

#[gpui::test]
fn production_commands_reject_missing_active_project_or_focused_group(cx: &mut TestAppContext) {
    let (root, mut window, state) = open_root(cx);

    let without_project = root_update(&mut window, &root, |root, window, cx| {
        root.new_terminal(path("C:/Program Files/PowerShell/7/pwsh.exe"), window, cx)
    });
    assert!(matches!(
        without_project,
        Err(AppRootError::ProjectNotActive)
    ));

    open_generated_project(&root, &mut window, "D:/work/generated");
    let without_group = root_update(&mut window, &root, |root, window, cx| {
        root.execute_command(
            CommandId::SplitRight,
            CommandSource::Application,
            CommandTarget::Focused,
            Some(CommandParameters::Split {
                ratio: 0.5,
                viewport: LogicalSize::new(1200.0, 800.0),
                shell: path("C:/Program Files/PowerShell/7/pwsh.exe"),
            }),
            window,
            cx,
        )
    });
    assert!(matches!(without_group, Err(AppRootError::MissingPanel)));
    let without_focus = root_update(&mut window, &root, |root, window, cx| {
        root.execute_command(
            CommandId::CloseActiveTerminal,
            CommandSource::Application,
            CommandTarget::Focused,
            None,
            window,
            cx,
        )
    });
    assert!(matches!(without_focus, Err(AppRootError::MissingPanel)));
    assert_eq!(state.borrow().attempts, 0);
}
