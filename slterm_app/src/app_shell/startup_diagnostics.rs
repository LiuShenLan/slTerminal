//! 启动维护失败的只读诊断与重试窗口。

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    App, AppContext as _, Context, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, Styled as _, Window, div,
};
use gpui_component::{
    ActiveTheme as _, Root, TitleBar,
    button::{Button, ButtonVariants as _},
};

use slterm_path::AppPaths;

use super::config::Settings;
use super::ui_scale;
use crate::app_shell::app_root::DomainRecoveryFailure;
use crate::i18n::{Message, UiLanguage};
use crate::persistence::startup::MaintenanceStage;
use crate::persistence::workspace_writer::WorkspaceWriterError;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ShellRunOutcome {
    #[default]
    Exit,
    RetryStartup,
}

/// 诊断窗的唯一失败源；领域恢复失败与维护失败共用只读分支。
#[derive(Debug)]
pub(crate) enum StartupFailure {
    Writer(WorkspaceWriterError),
    Domain(DomainRecoveryFailure),
}

fn diagnostic_facts_for(
    failure: &StartupFailure,
    settings_warning: Option<crate::settings_state::SettingsLoadWarning>,
) -> crate::diagnostics::DiagnosticFacts {
    use crate::diagnostics::DiagnosticDegradation;
    use crate::settings_state::SettingsLoadWarning as Warning;
    let degradation = match failure {
        StartupFailure::Writer(error) => {
            use WorkspaceWriterError as Error;
            match error {
                Error::Open(_) => DiagnosticDegradation::StartupWriterOpen,
                Error::Recovery(_) => DiagnosticDegradation::StartupWriterRecovery,
                Error::Spawn(_) => DiagnosticDegradation::StartupWriterSpawn,
                Error::Metadata(_) => DiagnosticDegradation::StartupWriterMetadata,
                Error::ProcessCreated(_) => DiagnosticDegradation::StartupWriterProcessCreated,
                Error::MaintenanceNeedsAttention(stage) => {
                    DiagnosticDegradation::StartupMaintenance(*stage)
                }
                Error::Maintenance(_) => DiagnosticDegradation::StartupWriterMaintenance,
                Error::DisasterCopy(_) => DiagnosticDegradation::StartupWriterDisasterCopy,
                Error::ViewKey(_) => DiagnosticDegradation::StartupWriterViewKey,
                Error::ViewState(_) => DiagnosticDegradation::StartupWriterViewState,
                Error::QueueFull => DiagnosticDegradation::StartupWriterQueueFull,
                Error::FlushFailed => DiagnosticDegradation::StartupWriterFlushFailed,
                Error::Stopped => DiagnosticDegradation::StartupWriterStopped,
                Error::SingleInstanceCleanupFailed => {
                    DiagnosticDegradation::StartupSingleInstanceCleanupFailed
                }
                Error::FinalCommitDecisionFailed => {
                    DiagnosticDegradation::StartupFinalCommitDecisionFailed
                }
            }
        }
        StartupFailure::Domain(DomainRecoveryFailure::Database) => {
            DiagnosticDegradation::StartupRecoveryDatabase
        }
        StartupFailure::Domain(DomainRecoveryFailure::Project) => {
            DiagnosticDegradation::StartupRecoveryProject
        }
        StartupFailure::Domain(DomainRecoveryFailure::Snapshot) => {
            DiagnosticDegradation::StartupRecoverySnapshot
        }
    };
    let mut degradations = vec![degradation];
    if let Some(warning) = settings_warning {
        degradations.push(match warning {
            Warning::Corrupted => DiagnosticDegradation::SettingsCorrupted,
            Warning::UnsupportedVersion(_) => DiagnosticDegradation::SettingsUnsupportedVersion,
            Warning::ReadFailed => DiagnosticDegradation::SettingsReadFailed,
        });
    }
    crate::diagnostics::DiagnosticFacts { degradations }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AbandonState {
    Idle,
    Confirm,
    Running,
    Failed,
}

/// 放弃目标：维护阻断与领域恢复失败共用同一归档后清理流程。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AbandonTarget {
    Maintenance(MaintenanceStage),
    ProjectRecovery,
    SnapshotRecovery,
}

fn abandon_target_for(failure: &StartupFailure) -> Option<AbandonTarget> {
    match failure {
        StartupFailure::Writer(WorkspaceWriterError::MaintenanceNeedsAttention(stage)) => {
            Some(AbandonTarget::Maintenance(*stage))
        }
        StartupFailure::Writer(WorkspaceWriterError::Maintenance(error)) => {
            let stage = match error {
                crate::persistence::startup::MaintenanceError::Journal(_) => {
                    MaintenanceStage::Journal
                }
                crate::persistence::startup::MaintenanceError::Close(_) => {
                    MaintenanceStage::CloseIntents
                }
                _ => MaintenanceStage::MaintenanceRequests,
            };
            Some(AbandonTarget::Maintenance(stage))
        }
        StartupFailure::Writer(WorkspaceWriterError::DisasterCopy(_)) => Some(
            AbandonTarget::Maintenance(MaintenanceStage::MaintenanceRequests),
        ),
        StartupFailure::Domain(DomainRecoveryFailure::Project) => {
            Some(AbandonTarget::ProjectRecovery)
        }
        StartupFailure::Domain(DomainRecoveryFailure::Snapshot) => {
            Some(AbandonTarget::SnapshotRecovery)
        }
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum CopyState {
    #[default]
    Idle,
    Copied,
    Failed,
}

pub(crate) struct StartupDiagnosticView {
    failure: StartupFailure,
    settings_warning: Option<crate::settings_state::SettingsLoadWarning>,
    paths: Option<AppPaths>,
    outcome: Rc<Cell<ShellRunOutcome>>,
    close_blocked: Rc<Cell<bool>>,
    abandon: AbandonState,
    abandon_task: Option<gpui::Task<()>>,
    #[cfg(test)]
    abandon_delay: Option<std::time::Duration>,
    windows: Arc<dyn crate::platform::windows_integration::WindowsIntegration>,
    open_dir_failed: bool,
    open_dir_task: Option<gpui::Task<()>>,
    copy_state: CopyState,
    copy_task: Option<gpui::Task<()>>,
}

impl StartupDiagnosticView {
    fn new(
        failure: StartupFailure,
        settings_warning: Option<crate::settings_state::SettingsLoadWarning>,
        paths: Option<AppPaths>,
        outcome: Rc<Cell<ShellRunOutcome>>,
        close_blocked: Rc<Cell<bool>>,
        windows: Arc<dyn crate::platform::windows_integration::WindowsIntegration>,
        _cx: &mut Context<'_, Self>,
    ) -> Self {
        Self {
            failure,
            settings_warning,
            paths,
            outcome,
            close_blocked,
            abandon: AbandonState::Idle,
            abandon_task: None,
            #[cfg(test)]
            abandon_delay: None,
            windows,
            open_dir_failed: false,
            open_dir_task: None,
            copy_state: CopyState::Idle,
            copy_task: None,
        }
    }

    fn retry(&self, window: &mut Window) {
        self.outcome.set(ShellRunOutcome::RetryStartup);
        window.remove_window();
    }

    fn abandon_target(&self) -> Option<AbandonTarget> {
        abandon_target_for(&self.failure)
    }

    /// 启动失败进入诊断报告：只映射封闭错误码，不携带底层文本。
    fn diagnostic_facts(&self) -> crate::diagnostics::DiagnosticFacts {
        diagnostic_facts_for(&self.failure, self.settings_warning)
    }

    fn abandon_clicked(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        match self.abandon {
            AbandonState::Idle | AbandonState::Failed => {
                self.abandon = AbandonState::Confirm;
                cx.notify();
            }
            AbandonState::Confirm => self.start_abandon(window, cx),
            AbandonState::Running => {}
        }
    }

    /// 归档与删除在后台执行；成功后关闭诊断窗，由外层重走同一启动链。
    fn start_abandon(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let (Some(paths), Some(target)) = (self.paths.clone(), self.abandon_target()) else {
            return;
        };
        self.abandon = AbandonState::Running;
        self.close_blocked.set(true);
        cx.notify();
        let executor = cx.background_executor().clone();
        #[cfg(test)]
        let abandon_delay = self.abandon_delay;
        let window_handle = window.window_handle();
        self.abandon_task = Some(cx.spawn(async move |this, cx| {
            #[cfg(test)]
            if let Some(delay) = abandon_delay {
                cx.background_executor().timer(delay).await;
            }
            let result = executor
                .spawn(async move {
                    match target {
                        AbandonTarget::Maintenance(stage) => {
                            crate::persistence::startup::abandon_maintenance_blockers(&paths, stage)
                                .map(|_| ())
                        }
                        AbandonTarget::ProjectRecovery => {
                            let registry =
                                crate::app_shell::app_root::workspace_view_state_registry();
                            crate::persistence::startup::abandon_project_recovery(&paths, &registry)
                                .map(|_| ())
                        }
                        AbandonTarget::SnapshotRecovery => {
                            crate::persistence::startup::abandon_snapshot_recovery(&paths)
                                .map(|_| ())
                        }
                    }
                })
                .await;
            let _ = window_handle.update(cx, |_, window, cx| {
                let _ = this.update(cx, |view, cx| match result {
                    Ok(()) => {
                        view.close_blocked.set(false);
                        view.outcome.set(ShellRunOutcome::RetryStartup);
                        window.remove_window();
                    }
                    Err(_) => {
                        view.close_blocked.set(false);
                        view.abandon = AbandonState::Failed;
                        cx.notify();
                    }
                });
            });
        }));
    }

    /// 打开本地数据根：经平台端口，失败只显示封闭提示。
    fn open_data_directory(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some(paths) = self.paths.clone() else {
            return;
        };
        let root = paths.local_root().to_path_buf();
        let windows = self.windows.clone();
        let window_handle = window.window_handle();
        self.open_dir_task = Some(cx.spawn(async move |this, cx| {
            let opened = cx
                .background_executor()
                .spawn(async move { windows.reveal_in_explorer(&root) })
                .await;
            let _ = window_handle.update(cx, |_, _, cx| {
                let _ = this.update(cx, |view, cx| {
                    view.open_dir_failed = opened.is_err();
                    cx.notify();
                });
            });
        }));
    }

    /// 复制诊断：后台构建同一白名单 DTO，前台写入剪贴板。
    fn copy_diagnostics(&mut self, cx: &mut Context<'_, Self>) {
        let facts = self.diagnostic_facts();
        self.copy_state = CopyState::Idle;
        cx.notify();
        self.copy_task = Some(cx.spawn(async move |this, cx| {
            let generated = cx
                .background_executor()
                .spawn(async move {
                    let mut report = crate::diagnostics::DiagnosticReport::new(
                        crate::diagnostics::DiagnosticSnapshot::current(facts),
                    );
                    report.collect_app_log(&crate::logging::current_log_path(), 200);
                    report.to_json()
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                if generated.is_empty() {
                    view.copy_state = CopyState::Failed;
                } else {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(generated));
                    view.copy_state = CopyState::Copied;
                }
                cx.notify();
            });
        }));
    }
}

impl StartupDiagnosticView {
    fn abandon_controls(
        &mut self,
        language: &UiLanguage,
        cx: &mut Context<'_, Self>,
    ) -> gpui::AnyElement {
        match self.abandon {
            AbandonState::Idle => Button::new("startup-diagnostics-abandon")
                .debug_selector(|| "startup-diagnostics-abandon".to_owned())
                .label(language.text(Message::StartupDiagnosticsAbandon))
                .ghost()
                .on_click(cx.listener(|this, _, window, cx| this.abandon_clicked(window, cx)))
                .into_any_element(),
            AbandonState::Confirm => div()
                .flex()
                .flex_col()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .max_w(ui_scale::px(560.0))
                        .text_center()
                        .text_color(cx.theme().danger)
                        .debug_selector(|| "startup-diagnostics-abandon-warning".to_owned())
                        .child(match self.abandon_target() {
                            Some(AbandonTarget::Maintenance(_)) | None => {
                                language.text(Message::StartupDiagnosticsAbandonWarning)
                            }
                            Some(
                                AbandonTarget::ProjectRecovery | AbandonTarget::SnapshotRecovery,
                            ) => language.text(Message::StartupDiagnosticsAbandonDomainWarning),
                        }),
                )
                .child(
                    div()
                        .flex()
                        .gap(ui_scale::px(12.0))
                        .child(
                            Button::new("startup-diagnostics-abandon-confirm")
                                .debug_selector(|| "startup-diagnostics-abandon-confirm".to_owned())
                                .label(language.text(Message::StartupDiagnosticsAbandonConfirm))
                                .primary()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.abandon_clicked(window, cx)
                                })),
                        )
                        .child(
                            Button::new("startup-diagnostics-abandon-cancel")
                                .debug_selector(|| "startup-diagnostics-abandon-cancel".to_owned())
                                .label(language.text(Message::StartupDiagnosticsCancel))
                                .ghost()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.abandon = AbandonState::Idle;
                                    cx.notify();
                                })),
                        ),
                )
                .into_any_element(),
            AbandonState::Running => div()
                .text_color(cx.theme().muted_foreground)
                .debug_selector(|| "startup-diagnostics-abandon-running".to_owned())
                .child(language.text(Message::StartupDiagnosticsAbandonRunning))
                .into_any_element(),
            AbandonState::Failed => div()
                .flex()
                .flex_col()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .max_w(ui_scale::px(560.0))
                        .text_center()
                        .text_color(cx.theme().danger)
                        .debug_selector(|| "startup-diagnostics-abandon-failed".to_owned())
                        .child(language.text(Message::StartupDiagnosticsAbandonFailed)),
                )
                .child(
                    Button::new("startup-diagnostics-abandon")
                        .debug_selector(|| "startup-diagnostics-abandon".to_owned())
                        .label(language.text(Message::StartupDiagnosticsAbandon))
                        .ghost()
                        .on_click(
                            cx.listener(|this, _, window, cx| this.abandon_clicked(window, cx)),
                        ),
                )
                .into_any_element(),
        }
    }
}

impl Render for StartupDiagnosticView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let language = cx.global::<Settings>().language;
        let running = self.abandon == AbandonState::Running;
        let mut content = div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(ui_scale::px(18.0))
            .child(
                div()
                    .debug_selector(|| "startup-diagnostics-title".to_owned())
                    .text_xl()
                    .child(language.text(Message::StartupDiagnosticsTitle)),
            )
            .child(
                div()
                    .debug_selector(|| "startup-diagnostics-message".to_owned())
                    .max_w(ui_scale::px(560.0))
                    .text_center()
                    .text_color(cx.theme().muted_foreground)
                    .child(diagnostic_message(&self.failure, language)),
            );
        if self.abandon_target().is_some() && self.paths.is_some() {
            content = content.child(self.abandon_controls(&language, cx));
        }
        if !running {
            let mut actions = div()
                .flex()
                .gap(ui_scale::px(12.0))
                .child(
                    Button::new("startup-diagnostics-retry")
                        .debug_selector(|| "startup-diagnostics-retry".to_owned())
                        .label(language.text(Message::StartupDiagnosticsRetry))
                        .primary()
                        .on_click(cx.listener(|this, _, window, _| this.retry(window))),
                )
                .child(
                    Button::new("startup-diagnostics-exit")
                        .debug_selector(|| "startup-diagnostics-exit".to_owned())
                        .label(language.text(Message::StartupDiagnosticsExit))
                        .ghost()
                        .on_click(cx.listener(|_, _, window, _| window.remove_window())),
                );
            if self.paths.is_some() {
                actions = actions
                    .child(
                        Button::new("startup-diagnostics-open-data-dir")
                            .debug_selector(|| "startup-diagnostics-open-data-dir".to_owned())
                            .label(language.text(Message::StartupDiagnosticsOpenDataDir))
                            .ghost()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_data_directory(window, cx)
                            })),
                    )
                    .child(
                        Button::new("startup-diagnostics-copy")
                            .debug_selector(|| "startup-diagnostics-copy".to_owned())
                            .label(language.text(Message::StartupDiagnosticsCopyDiagnostics))
                            .ghost()
                            .on_click(cx.listener(|this, _, _, cx| this.copy_diagnostics(cx))),
                    );
            }
            content = content.child(actions);
            match self.copy_state {
                CopyState::Copied => {
                    content = content.child(
                        div()
                            .debug_selector(|| "startup-diagnostics-copy-copied".to_owned())
                            .text_color(cx.theme().muted_foreground)
                            .child(language.text(Message::StartupDiagnosticsCopied)),
                    );
                }
                CopyState::Failed => {
                    content = content.child(
                        div()
                            .debug_selector(|| "startup-diagnostics-copy-failed".to_owned())
                            .text_color(cx.theme().danger)
                            .child(language.text(Message::StartupDiagnosticsCopyFailed)),
                    );
                }
                CopyState::Idle => {}
            }
            if self.open_dir_failed {
                content = content.child(
                    div()
                        .debug_selector(|| "startup-diagnostics-open-data-dir-failed".to_owned())
                        .text_color(cx.theme().danger)
                        .child(language.text(Message::StartupDiagnosticsOpenDataDirFailed)),
                );
            }
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(
                div()
                    .debug_selector(|| "startup-diagnostics-titlebar".to_owned())
                    .child(TitleBar::new().child(div().text_sm().child(crate::brand::NAME))),
            )
            .child(content)
    }
}

fn install_window_close(window: &mut Window, cx: &mut App, close_blocked: Rc<Cell<bool>>) {
    // 放弃任务运行期间必须完成归档/删除并回投终态，禁止原生关窗提前销毁窗口。
    window.on_window_should_close(cx, move |_, _| !close_blocked.get());
}

fn diagnostic_message(failure: &StartupFailure, language: UiLanguage) -> String {
    let error = match failure {
        StartupFailure::Writer(error) => error,
        StartupFailure::Domain(DomainRecoveryFailure::Database) => {
            return language
                .text(Message::StartupDiagnosticsDatabaseUnavailable)
                .to_owned();
        }
        StartupFailure::Domain(DomainRecoveryFailure::Project) => {
            return language
                .text(Message::StartupDiagnosticsProjectRecoveryFailed)
                .to_owned();
        }
        StartupFailure::Domain(DomainRecoveryFailure::Snapshot) => {
            return language
                .text(Message::StartupDiagnosticsSnapshotRecoveryFailed)
                .to_owned();
        }
    };
    if let WorkspaceWriterError::MaintenanceNeedsAttention(stage) = error {
        let stage = match stage {
            MaintenanceStage::Journal => Message::StartupDiagnosticsStageJournal,
            MaintenanceStage::MaintenanceRequests => {
                Message::StartupDiagnosticsStageMaintenanceRequests
            }
            MaintenanceStage::CloseIntents => Message::StartupDiagnosticsStageCloseIntents,
        };
        language.format(
            Message::StartupDiagnosticsAttention,
            &[("stage", language.text(stage))],
        )
    } else {
        language
            .text(Message::StartupDiagnosticsDescription)
            .to_owned()
    }
}

/// 诊断初始化不得读取并修复设置，也不得进入终端后台链。
fn init_diagnostic(cx: &mut App) {
    super::register_bundled_fonts(cx);
    gpui_component::init(cx);
    // 诊断链复用已在进入 GPUI 前应用的进程级缩放，避免 Settings 快照与
    // ui_scale::px/启动几何分叉。
    let settings = Settings {
        ui_scale: (ui_scale::ui_scale() * 100.0).round(),
        ..Settings::default()
    };
    gpui_component::set_locale(settings.language.gpui_component_locale());
    cx.set_global(settings);
    gpui_component::Theme::change(gpui_component::ThemeMode::Dark, None, cx);
    // 进程级缩放在进入诊断链前已应用；这里只同步主题字号，不读取设置文件。
    crate::app_shell::theme::sync_ui_scale_font_size(cx);
}

fn handle_open_result<E: std::fmt::Display>(
    result: Result<gpui::AnyWindowHandle, E>,
    deferred_show: bool,
    cx: &mut App,
    quit: impl FnOnce(&mut App),
) {
    match result {
        Ok(handle) if deferred_show => {
            crate::platform::startup::first_frame::present_then_show(handle, cx, || {});
        }
        Ok(_) => {}
        Err(error) => {
            log::error!("failed to open startup diagnostics: {error}");
            quit(cx);
        }
    }
}

/// 诊断窗不创建 writer、单实例服务或 PTY；重试只关闭本窗，由外层重新进入启动链。
pub(crate) fn run(
    error: WorkspaceWriterError,
    paths: AppPaths,
    settings_warning: Option<crate::settings_state::SettingsLoadWarning>,
) -> ShellRunOutcome {
    run_failure(StartupFailure::Writer(error), paths, settings_warning)
}

/// 领域恢复失败与维护失败共用同一只读诊断与重试链。
pub(crate) fn run_domain(
    failure: DomainRecoveryFailure,
    paths: AppPaths,
    settings_warning: Option<crate::settings_state::SettingsLoadWarning>,
) -> ShellRunOutcome {
    run_failure(StartupFailure::Domain(failure), paths, settings_warning)
}

/// 诊断窗平台端口集合：新增能力在此扩展，避免逐项参数化。
struct DiagnosticWindowPorts {
    windows: Arc<dyn crate::platform::windows_integration::WindowsIntegration>,
}

/// 诊断窗装配单点：生产传系统端口，测试传假端口，调用可被记录。
fn prepare_diagnostic_window(
    window: &mut Window,
    cx: &mut App,
    failure: StartupFailure,
    settings_warning: Option<crate::settings_state::SettingsLoadWarning>,
    paths: Option<AppPaths>,
    outcome: Rc<Cell<ShellRunOutcome>>,
    ports: DiagnosticWindowPorts,
) -> gpui::Entity<StartupDiagnosticView> {
    window.set_window_title(crate::brand::NAME);
    super::windowing::apply_window_icon(window, ports.windows.as_ref());
    let close_blocked = Rc::new(Cell::new(false));
    install_window_close(window, cx, close_blocked.clone());
    cx.new(|cx| {
        StartupDiagnosticView::new(
            failure,
            settings_warning,
            paths,
            outcome,
            close_blocked,
            ports.windows,
            cx,
        )
    })
}

fn run_failure(
    failure: StartupFailure,
    paths: AppPaths,
    settings_warning: Option<crate::settings_state::SettingsLoadWarning>,
) -> ShellRunOutcome {
    let outcome = Rc::new(Cell::new(ShellRunOutcome::Exit));
    let view_outcome = outcome.clone();
    let application = gpui_platform::application()
        .with_assets(super::assets::SltermAssets)
        .with_quit_mode(gpui::QuitMode::LastWindowClosed);
    application.run(move |cx| {
        init_diagnostic(cx);
        let mut options = super::windowing::workspace_window_options(cx, true, None);
        let deferred_show = crate::platform::startup::first_frame::defer_show(&mut options);
        let result = cx.open_window(options, move |window, cx| {
            let view = prepare_diagnostic_window(
                window,
                cx,
                failure,
                settings_warning,
                Some(paths),
                view_outcome.clone(),
                DiagnosticWindowPorts {
                    windows: Arc::new(
                        crate::platform::windows_integration::SystemWindowsIntegration,
                    ),
                },
            );
            cx.new(|cx| Root::new(view, window, cx))
        });
        handle_open_result(
            result.map(|handle| handle.into()),
            deferred_show,
            cx,
            |cx| cx.quit(),
        );
    });
    outcome.get()
}

#[cfg(all(test, feature = "gpui-test-support"))]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;
    use std::sync::Arc;

    use crate::platform::windows_integration::FakeWindowsIntegration;

    use gpui::{Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext};
    use gpui_component::Root;

    use super::{ShellRunOutcome, StartupDiagnosticView, StartupFailure, diagnostic_message};
    use crate::app_shell::app_root::DomainRecoveryFailure;
    use crate::i18n::UiLanguage;
    use crate::persistence::startup::MaintenanceStage;
    use crate::persistence::workspace_writer::WorkspaceWriterError;

    fn open_diagnostic(
        cx: &mut TestAppContext,
        failure: StartupFailure,
    ) -> (
        Entity<StartupDiagnosticView>,
        VisualTestContext,
        Rc<Cell<ShellRunOutcome>>,
    ) {
        open_diagnostic_with(cx, failure, None)
    }

    fn open_diagnostic_with(
        cx: &mut TestAppContext,
        failure: StartupFailure,
        paths: Option<slterm_path::AppPaths>,
    ) -> (
        Entity<StartupDiagnosticView>,
        VisualTestContext,
        Rc<Cell<ShellRunOutcome>>,
    ) {
        let fake = Arc::new(FakeWindowsIntegration::default());
        open_diagnostic_with_port(cx, failure, paths, fake)
    }

    fn open_diagnostic_with_port(
        cx: &mut TestAppContext,
        failure: StartupFailure,
        paths: Option<slterm_path::AppPaths>,
        windows: Arc<FakeWindowsIntegration>,
    ) -> (
        Entity<StartupDiagnosticView>,
        VisualTestContext,
        Rc<Cell<ShellRunOutcome>>,
    ) {
        cx.update(|cx| {
            gpui_component::init(cx);
            cx.set_global(crate::app_shell::config::Settings::default());
            crate::app_shell::theme::apply_dark_theme(cx);
        });
        let outcome = Rc::new(Cell::new(ShellRunOutcome::Exit));
        let mut slot = None;
        let window_size = cx.update(|cx| gpui::Bounds::maximized(None, cx).size);
        let window = cx.open_window(window_size, |window, cx| {
            let view = super::prepare_diagnostic_window(
                window,
                cx,
                failure,
                None,
                paths,
                outcome.clone(),
                super::DiagnosticWindowPorts {
                    windows: windows.clone(),
                },
            );
            slot = Some(view.clone());
            Root::new(view, window, cx)
        });
        let mut window = VisualTestContext::from_window(window.into(), cx);
        window.run_until_parked();
        window.refresh().unwrap();
        window.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        (slot.unwrap(), window, outcome)
    }

    #[test]
    fn diagnostic_messages_are_localized_and_sanitized() {
        let attention = StartupFailure::Writer(WorkspaceWriterError::MaintenanceNeedsAttention(
            MaintenanceStage::CloseIntents,
        ));
        assert_eq!(
            diagnostic_message(&attention, UiLanguage::ZhCn),
            "启动维护需要人工处理：关闭意图"
        );
        assert_eq!(
            diagnostic_message(&attention, UiLanguage::EnUs),
            "Startup maintenance needs attention: close intents"
        );
        assert_eq!(
            diagnostic_message(
                &StartupFailure::Writer(WorkspaceWriterError::Stopped),
                UiLanguage::ZhCn
            ),
            "启动维护未完成，未启动终端或后台写入。"
        );
        assert_eq!(
            diagnostic_message(
                &StartupFailure::Domain(DomainRecoveryFailure::Snapshot),
                UiLanguage::ZhCn
            ),
            "文档恢复未完成；记录与草稿保持原样。请处理损坏数据后重试。"
        );
        assert_eq!(
            diagnostic_message(
                &StartupFailure::Domain(DomainRecoveryFailure::Project),
                UiLanguage::EnUs
            ),
            "The saved layout could not be restored. Records are unchanged; retry after fixing the corrupt data."
        );
    }

    /// 诊断窗初始化必须采用进程级界面缩放，不读取设置文件。
    #[gpui::test]
    fn diagnostic_init_uses_the_process_ui_scale(cx: &mut TestAppContext) {
        for (percent, factor) in [(150.0_f32, 1.5_f32), (200.0, 2.0)] {
            crate::app_shell::ui_scale::apply_percent(percent);
            cx.update(super::init_diagnostic);
            cx.update(|cx| {
                use gpui_component::ActiveTheme as _;
                assert_eq!(
                    cx.theme().font_size,
                    gpui::px(16.0 * factor),
                    "诊断窗主题字号必须跟随进程级缩放"
                );
                let settings = cx.global::<crate::app_shell::config::Settings>();
                assert_eq!(
                    settings.ui_scale, percent,
                    "诊断 Settings 快照的 ui_scale 必须与进程级缩放一致"
                );
                assert_eq!(
                    settings.effective_terminal_font_size_px(),
                    14.0 * factor,
                    "诊断启动几何读取的有效字号必须同倍率"
                );
            });
        }
        crate::app_shell::ui_scale::apply_percent(100.0);
    }

    #[gpui::test]
    fn retry_button_returns_retry_without_starting_workspace(cx: &mut TestAppContext) {
        let (view, mut window, outcome) = open_diagnostic(
            cx,
            StartupFailure::Writer(WorkspaceWriterError::MaintenanceNeedsAttention(
                MaintenanceStage::Journal,
            )),
        );
        let weak = view.downgrade();
        let retry = window.debug_bounds("startup-diagnostics-retry").unwrap();

        window.simulate_mouse_down(retry.center(), MouseButton::Left, Modifiers::default());
        window.simulate_mouse_up(retry.center(), MouseButton::Left, Modifiers::default());
        window.run_until_parked();

        assert_eq!(outcome.get(), ShellRunOutcome::RetryStartup);
        drop(view);
        cx.update(|_| {});
        weak.assert_released();
    }

    #[test]
    fn retry_loop_reenters_same_startup_with_original_cwd() {
        let mut attempts = Vec::new();
        crate::app_shell::run_shell_loop(Some(std::path::PathBuf::from("D:/work/a")), |cwd| {
            attempts.push(cwd);
            if attempts.len() == 1 {
                ShellRunOutcome::RetryStartup
            } else {
                ShellRunOutcome::Exit
            }
        });

        assert_eq!(
            attempts,
            vec![
                Some(std::path::PathBuf::from("D:/work/a")),
                Some(std::path::PathBuf::from("D:/work/a"))
            ]
        );
    }

    #[test]
    fn diagnostic_init_excludes_settings_recovery_and_background_effects() {
        let source = include_str!("startup_diagnostics.rs");
        let start = source.find("fn init_diagnostic").unwrap();
        let end = source[start..].find("\nfn handle_open_result").unwrap();
        let init = &source[start..start + end];
        for forbidden in [
            "Settings::load",
            "apply_dark_theme",
            "gpui_terminal::init",
            "app_root::keymap",
        ] {
            assert!(!init.contains(forbidden), "诊断初始化不得包含 {forbidden}");
        }
        let run_start = source.find("pub(crate) fn run(").unwrap();
        let run_end = source[run_start..].find("#[cfg(all(test").unwrap();
        let run = &source[run_start..run_start + run_end];
        assert!(run.contains("init_diagnostic(cx)"));
        assert!(!run.contains("super::init(cx)"));
    }

    #[gpui::test]
    fn open_failure_requests_quit(cx: &mut TestAppContext) {
        let quit = Cell::new(false);
        cx.update(|cx| {
            super::handle_open_result(Err("injected open failure"), false, cx, |_| quit.set(true));
        });
        assert!(quit.get());
    }

    #[gpui::test]
    fn closing_diagnostic_returns_exit(cx: &mut TestAppContext) {
        let (view, mut window, outcome) =
            open_diagnostic(cx, StartupFailure::Writer(WorkspaceWriterError::Stopped));
        let weak = view.downgrade();

        assert!(window.simulate_close());
        window.update(|window, _| window.remove_window());
        window.run_until_parked();

        assert_eq!(outcome.get(), ShellRunOutcome::Exit);
        drop(view);
        cx.update(|_| {});
        weak.assert_released();
    }

    /// 显式放弃必须二次确认、先归档再删除，并在完成后请求重试启动。
    #[gpui::test]
    fn abandon_unfinished_close_intent_archives_then_retries(cx: &mut TestAppContext) {
        use crate::persistence::close::{CloseCommitStatus, PersistedCloseIntent};
        use crate::persistence::metadata::RunMarker;
        use crate::persistence::workspace::WorkspaceDatabase;
        use slterm_workspace::{CloseIntent, CloseScope};

        const EPOCH: &str = "epoch-diagnostic-abandon";
        let temp = tempfile::tempdir().unwrap();
        let paths =
            slterm_path::AppPaths::new(temp.path().join("config"), temp.path().join("local"))
                .unwrap();
        {
            let mut store = WorkspaceDatabase::open(&paths).unwrap();
            store
                .begin_run(
                    EPOCH,
                    RunMarker {
                        run_id: "run-diagnostic".into(),
                        process_id: 1,
                        process_created_at_ms: 1,
                    },
                )
                .unwrap();
            store
                .register_close_intent(&PersistedCloseIntent {
                    save_completed: false,
                    close_id: "close-diagnostic".into(),
                    scope: CloseScope::ApplicationExit,
                    store_epoch: EPOCH.into(),
                    intent: CloseIntent::new(Vec::new(), [7; 32]).unwrap(),
                    commit_status: CloseCommitStatus::Collected,
                })
                .unwrap();
        }
        let (view, mut window, outcome) = open_diagnostic_with(
            cx,
            StartupFailure::Writer(WorkspaceWriterError::MaintenanceNeedsAttention(
                MaintenanceStage::CloseIntents,
            )),
            Some(paths.clone()),
        );
        cx.update(|cx| {
            view.update(cx, |view, _| {
                view.abandon_delay = Some(std::time::Duration::from_millis(100));
            });
        });

        let abandon = window
            .debug_bounds("startup-diagnostics-abandon")
            .expect("维护阻断必须提供放弃入口");
        window.simulate_click(abandon.center(), Modifiers::default());
        window.run_until_parked();
        window.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        assert!(
            window
                .debug_bounds("startup-diagnostics-abandon-warning")
                .is_some(),
            "放弃前必须展示不可撤销警告"
        );
        let confirm = window
            .debug_bounds("startup-diagnostics-abandon-confirm")
            .unwrap();
        window.simulate_click(confirm.center(), Modifiers::default());
        assert!(
            !window.simulate_close(),
            "放弃任务 Running 期间原生关窗必须被拒绝"
        );
        assert_eq!(
            outcome.get(),
            ShellRunOutcome::Exit,
            "后台归档/删除完成前不得提前退出"
        );
        window
            .executor()
            .advance_clock(std::time::Duration::from_millis(100));
        window.run_until_parked();

        assert_eq!(outcome.get(), ShellRunOutcome::RetryStartup);
        let mut store = WorkspaceDatabase::open(&paths).unwrap();
        assert!(store.unfinished_close_intents().unwrap().is_empty());
        let archive = std::fs::read_dir(paths.local_root().join("recovery-abandon"))
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "db"))
            .count();
        assert_eq!(archive, 1, "删除前必须留有整库诊断副本");
        drop(view);
    }

    /// 领域恢复失败必须复用安全放弃：归档后清除项目聚合并请求重试启动。
    #[gpui::test]
    fn domain_project_failure_offers_abandon_and_clears_projects(cx: &mut TestAppContext) {
        use crate::persistence::metadata::RunMarker;
        use crate::persistence::workspace::WorkspaceDatabase;

        let temp = tempfile::tempdir().unwrap();
        let paths =
            slterm_path::AppPaths::new(temp.path().join("config"), temp.path().join("local"))
                .unwrap();
        {
            let mut store = WorkspaceDatabase::open(&paths).unwrap();
            store
                .begin_run(
                    "epoch-domain-abandon",
                    RunMarker {
                        run_id: "run-domain".into(),
                        process_id: 1,
                        process_created_at_ms: 1,
                    },
                )
                .unwrap();
            let mut snapshot = slterm_workspace::ProjectSnapshot::default();
            snapshot
                .edit_registry(|registry| {
                    registry.add_project(
                        "00000000-0000-7000-8000-000000000001".parse().unwrap(),
                        slterm_path::CanonicalPath::new("D:/work").unwrap(),
                    )
                })
                .unwrap();
            store.save_project_snapshot(&snapshot).unwrap();
        }
        let (view, mut window, outcome) = open_diagnostic_with(
            cx,
            StartupFailure::Domain(DomainRecoveryFailure::Project),
            Some(paths.clone()),
        );

        let abandon = window
            .debug_bounds("startup-diagnostics-abandon")
            .expect("领域恢复失败必须提供放弃入口");
        window.simulate_click(abandon.center(), Modifiers::default());
        window.run_until_parked();
        window.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        assert!(
            window
                .debug_bounds("startup-diagnostics-abandon-warning")
                .is_some(),
            "领域放弃必须先展示归档与清理范围"
        );
        let confirm = window
            .debug_bounds("startup-diagnostics-abandon-confirm")
            .unwrap();
        window.simulate_click(confirm.center(), Modifiers::default());
        window.run_until_parked();

        assert_eq!(outcome.get(), ShellRunOutcome::RetryStartup);
        let raw = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
        let remaining: i64 = raw
            .query_row("SELECT COUNT(*) FROM projects", [], |row| row.get(0))
            .unwrap();
        assert_eq!(remaining, 0, "放弃后必须以空工作区重走启动链");
        assert!(
            std::fs::read_dir(paths.local_root().join("recovery-abandon"))
                .unwrap()
                .filter_map(Result::ok)
                .any(|entry| entry.path().extension().is_some_and(|ext| ext == "db")),
            "删除前必须留有整库归档"
        );
        drop(view);
    }

    /// 诊断窗必须能经平台端口打开数据目录。
    #[gpui::test]
    fn diagnostic_window_opens_data_directory_through_platform_port(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let paths =
            slterm_path::AppPaths::new(temp.path().join("config"), temp.path().join("local"))
                .unwrap();
        let fake = Arc::new(FakeWindowsIntegration::default());
        let (_view, mut window, _outcome) = open_diagnostic_with_port(
            cx,
            StartupFailure::Domain(DomainRecoveryFailure::Project),
            Some(paths.clone()),
            fake.clone(),
        );
        let open = window
            .debug_bounds("startup-diagnostics-open-data-dir")
            .expect("诊断窗必须提供打开数据目录入口");
        window.simulate_click(open.center(), Modifiers::default());
        window.run_until_parked();
        assert_eq!(
            fake.take_revealed(),
            vec![paths.local_root().to_path_buf()],
            "打开数据目录必须走平台端口并指向本地数据根"
        );
    }

    /// 诊断窗复制的报告必须携带真实启动失败码，而不是恒为健康。
    #[gpui::test]
    fn diagnostic_copy_reports_startup_failure_code(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let paths =
            slterm_path::AppPaths::new(temp.path().join("config"), temp.path().join("local"))
                .unwrap();
        let (_view, mut window, _outcome) = open_diagnostic_with(
            cx,
            StartupFailure::Writer(WorkspaceWriterError::MaintenanceNeedsAttention(
                MaintenanceStage::Journal,
            )),
            Some(paths),
        );
        let copy = window
            .debug_bounds("startup-diagnostics-copy")
            .expect("诊断窗必须提供复制诊断入口");
        window.simulate_click(copy.center(), Modifiers::default());
        for _ in 0..20 {
            window.run_until_parked();
        }
        let text = cx
            .update(|cx| cx.read_from_clipboard().and_then(|item| item.text()))
            .expect("复制诊断必须写入剪贴板");
        let report: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(report["snapshot"]["healthy"], false);
        assert_eq!(
            report["snapshot"]["last_error_code"],
            "startup_maintenance_journal"
        );
    }

    /// 诊断窗与主窗口共享自绘标题栏契约，不再出现无拖动/无控制钮的窗口。
    #[gpui::test]
    fn diagnostic_window_renders_a_title_bar(cx: &mut TestAppContext) {
        let (_view, mut window, _outcome) =
            open_diagnostic(cx, StartupFailure::Domain(DomainRecoveryFailure::Database));
        assert!(
            window
                .debug_bounds("startup-diagnostics-titlebar")
                .is_some(),
            "诊断窗必须渲染标题栏"
        );
        assert!(window.debug_bounds("startup-diagnostics-title").is_some());
    }

    /// 所有启动失败变体与设置降级都必须映射到封闭错误码，不得伪造健康。
    #[test]
    fn every_startup_failure_maps_to_a_closed_unhealthy_code() {
        use crate::app_shell::app_root::DomainRecoveryFailure;
        use crate::diagnostics::DiagnosticSnapshot;
        use crate::persistence::database::DatabaseError;
        use crate::persistence::metadata::MetadataError;
        use crate::persistence::startup::MaintenanceStage;
        use crate::persistence::startup::maintenance::MaintenanceError;
        use crate::persistence::startup::recovery::WorkspaceOpenError;
        use crate::persistence::workspace_writer::WorkspaceWriterError as E;
        use slterm_workspace::{ViewKeyError, ViewStateError};

        let failures: Vec<super::StartupFailure> = vec![
            super::StartupFailure::Writer(E::Open(DatabaseError::IncompatibleSchema)),
            super::StartupFailure::Writer(E::Recovery(WorkspaceOpenError::Isolation(
                std::io::Error::other("injected"),
            ))),
            super::StartupFailure::Writer(E::Spawn(std::io::Error::other("injected"))),
            super::StartupFailure::Writer(E::Metadata(MetadataError::InvalidMetadata)),
            super::StartupFailure::Writer(E::ProcessCreated(std::io::Error::other("injected"))),
            super::StartupFailure::Writer(E::MaintenanceNeedsAttention(
                MaintenanceStage::CloseIntents,
            )),
            super::StartupFailure::Writer(E::Maintenance(MaintenanceError::Database(
                DatabaseError::Corrupt,
            ))),
            super::StartupFailure::Writer(E::DisasterCopy(DatabaseError::Corrupt)),
            super::StartupFailure::Writer(E::ViewKey(ViewKeyError::UnknownKind)),
            super::StartupFailure::Writer(E::ViewState(ViewStateError::InvalidState)),
            super::StartupFailure::Writer(E::QueueFull),
            super::StartupFailure::Writer(E::FlushFailed),
            super::StartupFailure::Writer(E::Stopped),
            super::StartupFailure::Writer(E::SingleInstanceCleanupFailed),
            super::StartupFailure::Writer(E::FinalCommitDecisionFailed),
            super::StartupFailure::Domain(DomainRecoveryFailure::Database),
            super::StartupFailure::Domain(DomainRecoveryFailure::Project),
            super::StartupFailure::Domain(DomainRecoveryFailure::Snapshot),
        ];
        for failure in failures {
            let snapshot = DiagnosticSnapshot::current(super::diagnostic_facts_for(&failure, None));
            assert!(!snapshot.healthy, "启动失败必须标记不健康: {failure:?}");
            assert!(
                snapshot.last_error_code.is_some(),
                "启动失败必须给出封闭错误码: {failure:?}"
            );
        }
        for warning in [
            crate::settings_state::SettingsLoadWarning::Corrupted,
            crate::settings_state::SettingsLoadWarning::UnsupportedVersion(99),
            crate::settings_state::SettingsLoadWarning::ReadFailed,
        ] {
            let facts = super::diagnostic_facts_for(
                &super::StartupFailure::Writer(E::Stopped),
                Some(warning),
            );
            assert!(facts.degradations.len() >= 2, "设置降级必须汇入诊断事实");
            let snapshot = DiagnosticSnapshot::current(facts);
            assert!(!snapshot.healthy);
            assert!(snapshot.last_error_code.is_some());
        }
    }

    /// 诊断窗与主窗共用图标端口；虚拟窗口无原生句柄也必须留下调用记录。
    #[gpui::test]
    fn diagnostic_window_applies_the_icon_through_the_platform_port(cx: &mut TestAppContext) {
        let fake = Arc::new(FakeWindowsIntegration::default());
        let (_view, _window, _outcome) = open_diagnostic_with_port(
            cx,
            StartupFailure::Domain(DomainRecoveryFailure::Database),
            None,
            fake.clone(),
        );
        assert_eq!(
            fake.take_window_icon_calls(),
            vec![None],
            "诊断窗必须调用同一窗口图标端口"
        );
    }
}

#[cfg(test)]
mod abandon_target_tests {
    use super::*;

    #[test]
    fn maintenance_failures_have_abandon_targets() {
        for (error, expected) in [
            (
                crate::persistence::startup::MaintenanceError::Journal(
                    crate::persistence::journal::JournalError::CorruptRecord,
                ),
                MaintenanceStage::Journal,
            ),
            (
                crate::persistence::startup::MaintenanceError::Request(
                    crate::persistence::startup::MaintenanceRequestError::new("tampered"),
                ),
                MaintenanceStage::MaintenanceRequests,
            ),
            (
                crate::persistence::startup::MaintenanceError::Staged(std::io::Error::other("x")),
                MaintenanceStage::MaintenanceRequests,
            ),
            (
                crate::persistence::startup::MaintenanceError::Close(
                    crate::persistence::close::CloseStoreError::CorruptRecord,
                ),
                MaintenanceStage::CloseIntents,
            ),
        ] {
            let failure = StartupFailure::Writer(WorkspaceWriterError::Maintenance(error));
            assert_eq!(
                abandon_target_for(&failure),
                Some(AbandonTarget::Maintenance(expected))
            );
        }
    }
}
