//! GitShow 固定版本面板与后台对象读取接线。

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, Styled as _, Subscription,
    Window, div,
};
use gpui_component::{ActiveTheme as _, button::Button};
use slterm_document::{
    DocumentId, DocumentPageCache, DocumentTextRequest, LanguageId, LanguageRegistry, TextStateId,
};

use super::panel_host::PanelContent;
use crate::app_shell::config::Settings;
use crate::app_shell::paged_document::{BoundPageReader, PageReader};
use crate::app_shell::text_view::{
    DiffLineDecoration, DiffLineSide, DocumentSyntax, DocumentTextSnapshot, DocumentTextView,
    GitMark, PagedTextView,
};
use crate::git::{GitShowContent, GitShowOpenMaterial, GitShowSnapshot};
use crate::i18n::Message;

pub(crate) enum GitShowEvent {
    OpenInSystem,
    /// 手动刷新只重读创建时绑定的同一固定版本。
    Refresh,
    /// 固定版本正文的用户滚动；并排 Diff 用于同步工作区侧。
    Scrolled(usize),
    /// 固定 HEAD 侧的行标点击；携带 Head 侧别。
    OpenGitDiff {
        line: usize,
        side: DiffLineSide,
    },
}

impl EventEmitter<GitShowEvent> for GitShowView {}

enum GitShowBody {
    Loading,
    Text(Entity<DocumentTextView>),
    Paged(Entity<PagedTextView>),
    Binary,
    InvalidUtf8,
    Error,
}

/// 固定对象只拥有只读展示；没有 Registry、保存或 Editor 持久租约。
pub(crate) struct GitShowView {
    focus: FocusHandle,
    body: GitShowBody,
    snapshot: Option<GitShowSnapshot>,
    cache: Rc<RefCell<DocumentPageCache>>,
    document_id: Option<DocumentId>,
    open_material: Option<GitShowOpenMaterial>,
    subscriptions: Vec<Subscription>,
    generation: u64,
    /// 固定版本读取请求；手动刷新必须原样复用，不前进到新 HEAD。
    request: Option<(
        slterm_document::RepositoryBinding,
        slterm_document::RepoPath,
    )>,
    /// 初次或刷新读取失败；已有内容时必须保留正文并显示可重试错误。
    load_error: bool,
    /// 并排 Diff 注入的对侧占位行；快照替换后原样重放。
    diff_placeholders: Vec<(usize, u32)>,
    /// 并排 Diff 强制不换行。
    wrap_locked: bool,
    /// 并排 Diff 的语言覆盖；固定快照语法按该语言重建。
    language_override: Option<LanguageId>,
    /// 并排 Diff 的按侧行装饰；快照替换后原样重放。
    diff_decorations: Vec<DiffLineDecoration>,
    /// 并排 Diff 注入的 HEAD 侧行标；快照替换后原样重放。
    git_marks: Vec<GitMark>,
}

impl GitShowView {
    pub(crate) fn loading(
        cache: Rc<RefCell<DocumentPageCache>>,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        Self {
            focus: cx.focus_handle().tab_stop(true),
            body: GitShowBody::Loading,
            snapshot: None,
            cache,
            document_id: None,
            open_material: None,
            subscriptions: Vec::new(),
            generation: 0,
            request: None,
            load_error: false,
            diff_placeholders: Vec::new(),
            wrap_locked: false,
            language_override: None,
            diff_decorations: Vec::new(),
            git_marks: Vec::new(),
        }
    }

    /// HEAD 侧行标只由 Diff 复合视图注入，点击回报 Head 侧别。
    pub(crate) fn set_git_marks(&mut self, marks: Vec<GitMark>, cx: &mut Context<'_, Self>) {
        self.git_marks = marks;
        if let GitShowBody::Text(view) = &self.body {
            let marks = self.git_marks.clone();
            view.update(cx, |view, cx| view.set_git_marks(marks, cx));
        }
    }

    /// 并排 Diff 的 HEAD 侧装饰；固定正文替换后同样重放。
    pub(crate) fn set_diff_decorations(
        &mut self,
        decorations: Vec<DiffLineDecoration>,
        cx: &mut Context<'_, Self>,
    ) {
        self.diff_decorations = decorations;
        if let GitShowBody::Text(view) = &self.body {
            let decorations = self.diff_decorations.clone();
            view.update(cx, |view, cx| view.set_diff_decorations(decorations, cx));
        }
    }

    /// 语言覆盖来自 Diff ViewState；固定快照语法按新语言重建。
    pub(crate) fn set_language_override(
        &mut self,
        language_override: Option<LanguageId>,
        cx: &mut Context<'_, Self>,
    ) {
        if self.language_override == language_override {
            return;
        }
        self.language_override = language_override;
        self.rebuild_fixed_syntax(cx);
        cx.notify();
    }

    fn rebuild_fixed_syntax(&mut self, cx: &mut Context<'_, Self>) {
        let Some(snapshot) = self.snapshot.clone() else {
            return;
        };
        let GitShowContent::Text { text } = snapshot.content() else {
            return;
        };
        let automatic_language = LanguageRegistry::new()
            .for_path(Path::new(snapshot.path.as_str()))
            .unwrap_or(LanguageId::PlainText);
        let language = self.language_override.unwrap_or(automatic_language);
        let syntax = DocumentSyntax::fixed(language, ropey::Rope::from_str(text), 0)
            .map(|syntax| Rc::new(RefCell::new(syntax)));
        if let GitShowBody::Text(view) = &self.body {
            view.update(cx, |view, cx| view.apply_fixed_syntax(syntax, language, cx));
        }
    }

    /// 并排 Diff 的 HEAD 侧：注入占位行并锁定不换行。
    pub(crate) fn set_diff_placeholders(
        &mut self,
        anchors: Vec<(usize, u32)>,
        cx: &mut Context<'_, Self>,
    ) {
        self.diff_placeholders = anchors;
        if let GitShowBody::Text(view) = &self.body {
            let anchors = self.diff_placeholders.clone();
            view.update(cx, |view, cx| view.set_diff_placeholders(anchors, cx));
        }
    }

    pub(crate) fn lock_wrap(&mut self, cx: &mut Context<'_, Self>) {
        self.wrap_locked = true;
        if let GitShowBody::Text(view) = &self.body {
            view.update(cx, |view, cx| view.lock_wrap(cx));
        }
    }

    /// 记录固定版本请求；刷新只使用该绑定与路径。
    pub(crate) fn set_request(
        &mut self,
        binding: slterm_document::RepositoryBinding,
        path: slterm_document::RepoPath,
    ) {
        self.request = Some((binding, path));
    }

    pub(crate) fn refresh_request(
        &self,
    ) -> Option<(
        slterm_document::RepositoryBinding,
        slterm_document::RepoPath,
    )> {
        self.request.clone()
    }

    #[allow(dead_code)] // 消费点归 Diff 左侧固定 HEAD 视图。
    pub(crate) fn current_generation(&self) -> u64 {
        self.generation
    }

    /// 固定 HEAD 的行内语法 span；行内模式着色复用同一固定语法树。
    pub(crate) fn syntax_spans_for_line(
        &self,
        line: usize,
        cx: &App,
    ) -> Vec<(std::ops::Range<usize>, String)> {
        match &self.body {
            GitShowBody::Text(view) => view.read(cx).syntax_spans_for_line(line),
            _ => Vec::new(),
        }
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn text_view_for_test(&self) -> Option<Entity<DocumentTextView>> {
        match &self.body {
            GitShowBody::Text(view) => Some(view.clone()),
            _ => None,
        }
    }

    pub(crate) fn begin_load(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.generation
    }

    pub(crate) fn apply_result(
        &mut self,
        generation: u64,
        result: Result<GitShowSnapshot, crate::git::GitError>,
        cx: &mut Context<'_, Self>,
    ) {
        if generation != self.generation {
            return;
        }
        match result {
            Ok(snapshot) => {
                self.load_error = false;
                self.apply_snapshot(snapshot, cx);
            }
            Err(_) => {
                // 刷新失败必须保留最后一次成功内容；只有从未加载成功时才退化为错误体。
                self.load_error = true;
                if self.snapshot.is_none() {
                    self.close_body(cx);
                    self.body = GitShowBody::Error;
                }
                cx.notify();
            }
        }
    }

    fn apply_snapshot(&mut self, snapshot: GitShowSnapshot, cx: &mut Context<'_, Self>) {
        if self
            .snapshot
            .as_ref()
            .is_some_and(|current| current.blob == snapshot.blob)
        {
            self.snapshot = Some(snapshot);
            cx.notify();
            return;
        }
        self.close_body(cx);
        let document_id = DocumentId::from_uuid(uuid::Uuid::now_v7()).unwrap();
        let text_state = TextStateId::from_uuid(uuid::Uuid::now_v7()).unwrap();
        self.document_id = Some(document_id);
        let automatic_language = LanguageRegistry::new()
            .for_path(Path::new(snapshot.path.as_str()))
            .unwrap_or(LanguageId::PlainText);
        self.subscriptions.clear();
        let language = self.language_override.unwrap_or(automatic_language);
        self.body = match snapshot.content() {
            GitShowContent::Text { text } => {
                let syntax = DocumentSyntax::fixed(language, ropey::Rope::from_str(text), 0)
                    .map(|syntax| Rc::new(RefCell::new(syntax)));
                let editor = cx.new(|cx| {
                    DocumentTextView::fixed(
                        DocumentTextSnapshot {
                            text: ropey::Rope::from_str(text),
                            revision: 0,
                            text_state,
                            read_only: true,
                            manual_read_only: false,
                            inherently_read_only: true,
                            encoding: slterm_document::TextEncoding::default(),
                        },
                        document_id,
                        language,
                        syntax,
                        cx,
                    )
                });
                editor.update(cx, |editor, _| editor.share_focus(self.focus.clone()));
                editor.update(cx, |editor, _| {
                    editor.set_diff_line_side(DiffLineSide::Head)
                });
                if !self.git_marks.is_empty() {
                    let marks = self.git_marks.clone();
                    editor.update(cx, |editor, cx| editor.set_git_marks(marks, cx));
                }
                if self.wrap_locked {
                    editor.update(cx, |editor, cx| editor.lock_wrap(cx));
                }
                if !self.diff_placeholders.is_empty() {
                    let anchors = self.diff_placeholders.clone();
                    editor.update(cx, |editor, cx| editor.set_diff_placeholders(anchors, cx));
                }
                if !self.diff_decorations.is_empty() {
                    let decorations = self.diff_decorations.clone();
                    editor.update(cx, |editor, cx| {
                        editor.set_diff_decorations(decorations, cx)
                    });
                }
                self.subscriptions.push(cx.subscribe(
                    &editor,
                    |_, _, event: &crate::app_shell::text_view::DocumentTextEvent, cx| {
                        let _ = super::panel_render_guard::guard_panel_callback(
                            "gitshow_editor_event",
                            || match event {
                                crate::app_shell::text_view::DocumentTextEvent::OpenInSystem => {
                                    cx.emit(GitShowEvent::OpenInSystem);
                                }
                                crate::app_shell::text_view::DocumentTextEvent::Scrolled(line) => {
                                    cx.emit(GitShowEvent::Scrolled(*line));
                                }
                                crate::app_shell::text_view::DocumentTextEvent::OpenGitDiff {
                                    line,
                                    side,
                                } => {
                                    cx.emit(GitShowEvent::OpenGitDiff {
                                        line: *line,
                                        side: *side,
                                    });
                                }
                                _ => {}
                            },
                        );
                    },
                ));
                GitShowBody::Text(editor)
            }
            GitShowContent::Paged(source) => {
                let fixed = snapshot.clone();
                let reader: PageReader = Arc::new(move |page| {
                    fixed.page_text(page).ok_or_else(|| {
                        std::io::Error::new(std::io::ErrorKind::InvalidInput, "固定版本页号越界")
                    })
                });
                let reader = BoundPageReader::new(source, reader);
                let request = DocumentTextRequest::for_paged_snapshot(
                    document_id,
                    source.clone(),
                    snapshot.generation,
                );
                let cache = self.cache.clone();
                let paged = cx.new(|cx| {
                    PagedTextView::fixed(
                        source.clone(),
                        document_id,
                        text_state,
                        cache,
                        reader,
                        request,
                        cx,
                    )
                });
                paged.update(cx, |paged, _| paged.share_focus(self.focus.clone()));
                GitShowBody::Paged(paged)
            }
            GitShowContent::Binary => GitShowBody::Binary,
            GitShowContent::InvalidUtf8 => GitShowBody::InvalidUtf8,
        };
        self.snapshot = Some(snapshot);
        cx.notify();
    }

    #[allow(dead_code)] // 消费点归 Diff 左右侧共享面板焦点。
    pub(crate) fn share_focus(&mut self, focus: FocusHandle, cx: &mut App) {
        self.focus = focus.clone();
        match &self.body {
            GitShowBody::Text(view) => view.update(cx, |view, _| view.share_focus(focus)),
            GitShowBody::Paged(view) => view.update(cx, |view, _| view.share_focus(focus)),
            _ => {}
        }
    }

    pub(crate) fn reveal_line(&mut self, line: usize, cx: &mut App) {
        if let GitShowBody::Text(view) = &self.body {
            view.update(cx, |view, cx| view.reveal_line(line, cx));
        }
    }

    /// 并排 Diff 的对侧滚动：只改固定版本视口。
    pub(crate) fn set_scroll_line_from_peer(&mut self, line: usize, cx: &mut App) {
        if let GitShowBody::Text(view) = &self.body {
            view.update(cx, |view, cx| view.set_scroll_line_from_peer(line, cx));
        }
    }

    /// Diff 未变更区域折叠只作用于固定版本文本视图。
    pub(crate) fn set_diff_collapsed_ranges(
        &mut self,
        ranges: Vec<std::ops::Range<usize>>,
        cx: &mut App,
    ) {
        if let GitShowBody::Text(view) = &self.body {
            view.update(cx, |view, cx| view.set_diff_collapsed_ranges(ranges, cx));
        }
    }

    pub(crate) fn snapshot(&self) -> Option<GitShowSnapshot> {
        self.snapshot.clone()
    }

    pub(crate) fn set_open_material(&mut self, material: GitShowOpenMaterial) {
        self.open_material = Some(material);
    }

    fn close_body(&mut self, cx: &mut App) {
        if let GitShowBody::Paged(view) = &self.body {
            view.update(cx, |view, _| view.close());
        }
        if let Some(document_id) = self.document_id.take() {
            self.cache.borrow_mut().remove_document(document_id);
        }
        self.subscriptions.clear();
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn is_error_for_test(&self) -> bool {
        matches!(self.body, GitShowBody::Error)
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn set_transients_for_test(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let GitShowBody::Text(editor) = &self.body else {
            return;
        };
        editor.update(cx, |editor, cx| {
            gpui::EntityInputHandler::set_selected_text_range(editor, 0..5, window, cx);
            editor.set_scroll_for_test(3, 0);
        });
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn transients_for_test(&self, cx: &App) -> (usize, std::ops::Range<usize>) {
        let GitShowBody::Text(editor) = &self.body else {
            return (0, 0..0);
        };
        let state = editor.read(cx).scroll_state_for_test();
        (state.0, state.3)
    }

    fn message(&self, message: Message, open: bool, cx: &mut Context<'_, Self>) -> AnyElement {
        let language = cx.global::<Settings>().language;
        let mut view = div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_3()
            .track_focus(&self.focus)
            .bg(cx.theme().background)
            .text_color(cx.theme().muted_foreground)
            .child(language.text(message));
        if open {
            view = view.child(
                Button::new("gitshow-open-system")
                    .debug_selector(|| "gitshow-open-system".to_owned())
                    .label(language.text(Message::GitshowOpenSystem))
                    .on_click(cx.listener(|_, _, _, cx| {
                        cx.emit(GitShowEvent::OpenInSystem);
                    })),
            );
        }
        view.into_any_element()
    }

    /// 初次读取失败：保留面板并提供重试；重试只重读同一固定版本。
    fn error_message(&self, cx: &mut Context<'_, Self>) -> AnyElement {
        let language = cx.global::<Settings>().language;
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_3()
            .track_focus(&self.focus)
            .bg(cx.theme().background)
            .text_color(cx.theme().muted_foreground)
            .debug_selector(|| "gitshow-error".to_owned())
            .child(language.text(Message::GitshowReadFailed))
            .child(
                Button::new("gitshow-retry")
                    .debug_selector(|| "gitshow-retry".to_owned())
                    .label(language.text(Message::GitshowRetry))
                    .on_click(cx.listener(|_, _, _, cx| {
                        cx.emit(GitShowEvent::Refresh);
                    })),
            )
            .into_any_element()
    }
}

impl Focusable for GitShowView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for GitShowView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let content = match &self.body {
            GitShowBody::Loading => self.message(Message::GitshowLoading, false, cx),
            GitShowBody::Text(view) => view.clone().into_any_element(),
            GitShowBody::Paged(view) => view.clone().into_any_element(),
            GitShowBody::Binary => self.message(Message::GitshowBinary, true, cx),
            GitShowBody::InvalidUtf8 => self.message(Message::GitshowInvalidEncoding, true, cx),
            GitShowBody::Error => self.error_message(cx),
        };
        let language = cx.global::<Settings>().language;
        let mut panel = div().size_full().flex().flex_col().child(
            div()
                .flex()
                .items_center()
                .justify_end()
                .px_2()
                .py_1()
                .child(
                    Button::new("gitshow-refresh")
                        .debug_selector(|| "gitshow-refresh".to_owned())
                        .label(language.text(Message::GitshowRefresh))
                        .on_click(cx.listener(|_, _, _, cx| {
                            cx.emit(GitShowEvent::Refresh);
                        })),
                ),
        );
        // 刷新失败保留已加载正文，并以可见横幅提供重试。
        if self.load_error && self.snapshot.is_some() {
            panel = panel.child(
                div()
                    .px_2()
                    .py_1()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_color(cx.theme().danger)
                    .debug_selector(|| "gitshow-error-banner".to_owned())
                    .child(language.text(Message::GitshowRefreshFailed))
                    .child(
                        Button::new("gitshow-retry")
                            .debug_selector(|| "gitshow-retry".to_owned())
                            .label(language.text(Message::GitshowRetry))
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(GitShowEvent::Refresh);
                            })),
                    ),
            );
        }
        if self
            .snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot.requires_size_notice())
        {
            panel = panel.child(
                div()
                    .debug_selector(|| "gitshow-size-notice".to_owned())
                    .text_color(cx.theme().muted_foreground)
                    .child(language.text(Message::GitshowLarge)),
            );
        }
        panel
            .child(div().flex_1().min_h_0().child(content))
            .into_any_element()
    }
}

impl Drop for GitShowView {
    fn drop(&mut self) {
        if let Some(document_id) = self.document_id.take() {
            self.cache.borrow_mut().remove_document(document_id);
        }
        // PagedTextView::drop 会关闭在途任务；中转文件由 open_material Drop 清理。
    }
}

pub(crate) struct GitShowOpenRequest {
    pub(crate) project_id: slterm_workspace::ProjectId,
    pub(crate) target_group: Option<slterm_workspace::PanelGroupId>,
    pub(crate) binding: slterm_document::RepositoryBinding,
    pub(crate) path: slterm_document::RepoPath,
    pub(crate) focus: bool,
    pub(crate) activate_project: bool,
}

impl super::AppRoot {
    pub(crate) fn open_gitshow(
        &mut self,
        request: GitShowOpenRequest,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<slterm_workspace::PanelId, super::commands::AppRootError> {
        let GitShowOpenRequest {
            project_id,
            target_group,
            binding,
            path,
            focus,
            activate_project,
        } = request;
        self.ensure_not_closing()?;
        self.ensure_project_snapshot_command_allowed()?;
        self.ensure_project_snapshot_recovery_allowed()?;
        let commit_id = binding.head().clone();
        let view_key = slterm_workspace::ViewKey::GitShow {
            project_id,
            repository_binding: Box::new(binding),
            commit_id,
            repo_path: path,
        };
        if let Ok(panel_id) = self.panel_for_view(project_id, &view_key, cx) {
            self.activate_view(view_key, window, cx)?;
            return Ok(panel_id);
        }
        let already_in_layout = self
            .snapshot
            .registry()
            .project(project_id)
            .is_some_and(|project| project.layout().view_keys().contains(&view_key));
        let candidate = if already_in_layout {
            None
        } else {
            Some(self.snapshot.with_opened_view(
                project_id,
                target_group.ok_or(super::commands::AppRootError::MissingPanel)?,
                view_key.clone(),
            )?)
        };
        let cache = self.page_cache.clone();
        let installed = Rc::new(RefCell::new(None));
        let installed_in_build = installed.clone();
        let panel_id = self.install_panel(
            super::documents::DocumentPanelTarget {
                project_id,
                view: view_key.clone(),
                focus,
                activate_project,
            },
            window,
            cx,
            move |_, cx| {
                let view = cx.new(|cx| GitShowView::loading(cache, cx));
                let focus = view.read(cx).focus_handle(cx);
                *installed_in_build.borrow_mut() = Some(view.clone());
                (panel_content(view), focus)
            },
        )?;
        let view = installed
            .borrow()
            .clone()
            .expect("面板安装必须构造固定视图");
        let subscription = cx.subscribe_in(
            &view,
            window,
            move |root, view, event: &GitShowEvent, _, cx| {
                let handled =
                    super::panel_render_guard::guard_panel_callback("gitshow_view_event", || {
                        match event {
                            GitShowEvent::OpenInSystem => {
                                root.open_gitshow_system(panel_id, view.clone(), cx)
                            }
                            GitShowEvent::Refresh => {
                                root.refresh_gitshow(panel_id, view.clone(), cx)
                            }
                            GitShowEvent::Scrolled(_) | GitShowEvent::OpenGitDiff { .. } => {}
                        }
                    });
                if handled.is_none() {
                    super::events::notify_panel_callback_failed(cx);
                }
            },
        );
        self.panel_subscriptions.insert(panel_id, subscription);
        if let Some(candidate) = candidate {
            self.commit_project_snapshot(candidate, cx);
        }
        let slterm_workspace::ViewKey::GitShow {
            repository_binding,
            repo_path,
            ..
        } = &view_key
        else {
            unreachable!()
        };
        let binding = (**repository_binding).clone();
        let path = repo_path.clone();
        view.update(cx, |view, _| {
            view.set_request(binding.clone(), path.clone());
        });
        self.schedule_gitshow_load(panel_id, view, binding, path, cx);
        Ok(panel_id)
    }

    /// 手动刷新复用创建时的固定绑定与路径；失败保留已加载内容。
    fn refresh_gitshow(
        &mut self,
        panel_id: slterm_workspace::PanelId,
        view: Entity<GitShowView>,
        cx: &mut Context<'_, Self>,
    ) {
        if self.close_in_progress || self.application_close.is_some() || self.close_completed {
            return;
        }
        let Some((binding, path)) = view.read(cx).refresh_request() else {
            return;
        };
        self.schedule_gitshow_load(panel_id, view, binding, path, cx);
    }

    fn schedule_gitshow_load(
        &mut self,
        panel_id: slterm_workspace::PanelId,
        view: Entity<GitShowView>,
        binding: slterm_document::RepositoryBinding,
        path: slterm_document::RepoPath,
        cx: &mut Context<'_, Self>,
    ) {
        let task_id = super::task_service::TaskId::GitShowLoad(panel_id);
        if self.tasks.is_registered(task_id) {
            return;
        }
        let generation = view.update(cx, |view, _| view.begin_load());
        let grants = self.gitshow_grants(&binding);
        let git = self.git.clone();
        let executor = cx.background_executor().clone();
        let authorization_generation = crate::app_shell::authorization::current_generation();
        let load = executor.spawn(async move {
            git.show(
                &binding,
                &path,
                &grants,
                authorization_generation,
                generation,
            )
        });
        let task_view = view.downgrade();
        let registration = self.tasks.register_with(
            task_id,
            super::task_service::CancellationToken::new(),
            move || {
                cx.spawn(async move |root, cx| {
                    let result = load.await;
                    let _ = root.update(cx, |root, cx| {
                        let _ = task_view
                            .update(cx, |view, cx| view.apply_result(generation, result, cx));
                        root.tasks.complete(task_id);
                    });
                })
            },
        );
        if registration.is_err() {
            log::debug!("gitshow load already scheduled");
        }
    }

    pub(super) fn gitshow_grants(
        &self,
        binding: &slterm_document::RepositoryBinding,
    ) -> Vec<slterm_path::PathGrant> {
        let mut grants = self
            .snapshot
            .registry()
            .projects()
            .iter()
            .filter(|project| project.root_status() == slterm_workspace::ProjectRootStatus::Ready)
            .map(|project| slterm_path::PathGrant::project_root(project.root().clone()))
            .collect::<Vec<_>>();
        grants.extend(
            [
                binding.worktree_root(),
                binding.git_dir(),
                binding.common_dir(),
            ]
            .into_iter()
            .map(|path| slterm_path::PathGrant::repo_root(path.canonical_path().clone())),
        );
        grants
    }

    fn open_gitshow_system(
        &mut self,
        panel_id: slterm_workspace::PanelId,
        view: Entity<GitShowView>,
        cx: &mut Context<'_, Self>,
    ) {
        let task_id = super::task_service::TaskId::GitShowSystemOpen(panel_id);
        if self.tasks.is_registered(task_id) {
            return;
        }
        let Some(snapshot) = view.read(cx).snapshot() else {
            return;
        };
        let executor = cx.background_executor().clone();
        let open = executor.spawn(async move { crate::git::open_gitshow_snapshot(&snapshot) });
        let task_view = view.downgrade();
        let registration = self.tasks.register_with(
            task_id,
            super::task_service::CancellationToken::new(),
            move || {
                cx.spawn(async move |root, cx| {
                    let material = open.await;
                    let _ = root.update(cx, |root, cx| {
                        if let Ok(material) = material {
                            let _ =
                                task_view.update(cx, |view, _| view.set_open_material(material));
                        }
                        root.tasks.complete(task_id);
                    });
                })
            },
        );
        if registration.is_err() {
            log::debug!("gitshow system open already scheduled");
        }
    }
}

#[derive(Default, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct GitShowViewState {}

fn decode_view_state(
    key: &slterm_workspace::ViewKey,
    text: &str,
) -> Result<serde_json::Value, slterm_workspace::ViewStateDecodeError> {
    use slterm_workspace::ViewStateDecodeError;

    if !matches!(key, slterm_workspace::ViewKey::GitShow { .. }) {
        return Err(ViewStateDecodeError::Invalid);
    }
    let state: GitShowViewState =
        serde_json::from_str(text).map_err(|_| ViewStateDecodeError::Invalid)?;
    serde_json::to_value(state).map_err(|_| ViewStateDecodeError::Invalid)
}

pub(super) fn view_state_schema() -> slterm_workspace::ViewStateSchema {
    slterm_workspace::ViewStateSchema::new(
        slterm_workspace::ViewKeyKind::GitShow,
        decode_view_state,
    )
}

pub(crate) fn panel_content(view: Entity<GitShowView>) -> PanelContent {
    PanelContent::GitShow(view)
}
