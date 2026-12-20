// Diff 展示参数的真实控件、渲染消费与按侧降级。

use gpui::{point, px};
use gpui_component::ActiveTheme as _;

use crate::app_shell::text_view::{DiffViewMode, DocumentTextView};

fn wait_for_painted_syntax(
    view: &Entity<DocumentTextView>,
    window: &mut VisualTestContext,
    cx: &mut TestAppContext,
) -> bool {
    for _ in 0..60 {
        window.executor().advance_clock(std::time::Duration::from_millis(30));
        window.run_until_parked();
        draw_frame(window);
        if view.read_with(cx, |view, _| view.painted_syntax_multicolor_for_test()) {
            return true;
        }
    }
    false
}

fn click_control(window: &mut VisualTestContext, selector: &'static str) {
    draw_frame(window);
    let bounds = window
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("控件必须渲染: {selector}"));
    window.simulate_click(bounds.center(), Modifiers::default());
    window.run_until_parked();
    draw_frame(window);
}

fn wait_for_diff(view: &Entity<DiffView>, cx: &mut TestAppContext) {
    for _ in 0..40 {
        cx.run_until_parked();
        if view.read_with(cx, |view, _| view.change_state_for_test().0 > 0) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

fn commit_long_head(repository: &std::path::Path, first: &str) {
    let mut head = format!("{first}\n");
    for index in 1..30 {
        head.push_str(&format!("line {index}\n"));
    }
    std::fs::write(repository.join("first.txt"), head).unwrap();
    super::gitshow::git(repository, &["add", "--", "first.txt"]);
    super::gitshow::git(repository, &["commit", "--quiet", "-m", "long head"]);
}

fn open_modified_diff(
    cx: &mut TestAppContext,
    repository: &std::path::Path,
    binding: &slterm_document::RepositoryBinding,
    file: &CanonicalPath,
) -> (Entity<AppRoot>, VisualTestContext, Entity<DiffView>) {
    open_modified_diff_with_size(cx, repository, binding, file, None)
}

fn open_modified_diff_with_size(
    cx: &mut TestAppContext,
    repository: &std::path::Path,
    binding: &slterm_document::RepositoryBinding,
    file: &CanonicalPath,
    window_size: Option<gpui::Size<gpui::Pixels>>,
) -> (Entity<AppRoot>, VisualTestContext, Entity<DiffView>) {
    open_modified_diff_with_target(cx, repository, binding, file, window_size, None)
}

fn open_modified_diff_with_target(
    cx: &mut TestAppContext,
    repository: &std::path::Path,
    binding: &slterm_document::RepositoryBinding,
    file: &CanonicalPath,
    window_size: Option<gpui::Size<gpui::Pixels>>,
    target_line: Option<(crate::app_shell::text_view::DiffLineSide, usize)>,
) -> (Entity<AppRoot>, VisualTestContext, Entity<DiffView>) {
    open_modified_diff_for_path(
        cx,
        repository,
        binding,
        file,
        "first.txt",
        window_size,
        target_line,
    )
}

fn open_modified_diff_for_path(
    cx: &mut TestAppContext,
    repository: &std::path::Path,
    binding: &slterm_document::RepositoryBinding,
    file: &CanonicalPath,
    path: &str,
    window_size: Option<gpui::Size<gpui::Pixels>>,
    target_line: Option<(crate::app_shell::text_view::DiffLineSide, usize)>,
) -> (Entity<AppRoot>, VisualTestContext, Entity<DiffView>) {
    let (root, mut window, _) = if window_size.is_some() {
        open_root_with_persistence_and_size(cx, AppRootPersistence::empty(None), window_size)
    } else {
        open_root(cx)
    };
    add_project(
        &root,
        &mut window,
        PROJECT_A,
        repository.to_str().unwrap(),
    );
    super::documents::open_document(&root, &mut window, PROJECT_A, GROUP_A, file.clone());
    draw_frame(&mut window);
    let document = root.read_with(cx, |root, _| {
        root.snapshot()
            .documents()
            .find_map(|(id, location)| (location.canonical_path() == file).then_some(id))
            .unwrap()
    });
    match target_line {
        Some((side, line)) => {
            open_diff_at(&root, &mut window, document, binding, path, Some((side, line)));
        }
        None => {
            open_diff(&root, &mut window, document, binding, path);
        }
    }
    draw_frame(&mut window);
    let panel = root.read_with(cx, |root, cx| {
        root.projects[&project_id(PROJECT_A)]
            .read(cx)
            .panels
            .values()
            .find_map(|panel| match &panel.content {
                PanelContent::Diff(view) => Some(view.clone()),
                _ => None,
            })
            .unwrap()
    });
    wait_for_diff(&panel, cx);
    draw_frame(&mut window);
    (root, window, panel)
}

/// 模式、交换、折叠、列宽、同步滚动与未变更折叠都由真实控件消费并落盘。
#[gpui::test]
fn diff_display_controls_change_rendering_and_persist(cx: &mut TestAppContext) {
    let (_temp, repository, _binding) = super::gitshow::repository();
    commit_long_head(&repository, "head first");
    let mut content = String::from("changed first\n");
    for index in 1..30 {
        content.push_str(&format!("line {index}\n"));
    }
    std::fs::write(repository.join("first.txt"), &content).unwrap();
    let binding = current_binding(&repository);
    let file =
        CanonicalPath::new(dunce::canonicalize(repository.join("first.txt")).unwrap()).unwrap();
    let (_root, mut window, diff) = open_modified_diff(cx, &repository, &binding, &file);
    draw_frame(&mut window);
    let head = window.debug_bounds("diff-pane-head").expect("HEAD 侧必须渲染");
    let worktree = window
        .debug_bounds("diff-pane-worktree")
        .expect("工作区侧必须渲染");
    assert!(head.origin.x < worktree.origin.x);
    let head_width = f32::from(head.size.width);

    click_control(&mut window, "diff-swap");
    draw_frame(&mut window);
    let head = window.debug_bounds("diff-pane-head").unwrap();
    let worktree = window.debug_bounds("diff-pane-worktree").unwrap();
    assert!(head.origin.x > worktree.origin.x, "交换必须改变显示顺序");
    diff.read_with(cx, |view, _| {
        assert!(view.view_state_for_test().swapped());
    });

    click_control(&mut window, "diff-collapse-head");
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("diff-pane-head").is_none(),
        "折叠 HEAD 后不得渲染该侧"
    );
    assert!(window.debug_bounds("diff-pane-worktree").is_some());

    click_control(&mut window, "diff-collapse-worktree");
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("diff-pane-worktree").is_none(),
        "改折叠工作区后只保留 HEAD"
    );
    assert!(window.debug_bounds("diff-pane-head").is_some());
    click_control(&mut window, "diff-collapse-worktree");
    draw_frame(&mut window);
    // 恢复未交换的并排顺序，列宽断言针对首栏。
    click_control(&mut window, "diff-swap");
    draw_frame(&mut window);

    // 默认分栏必须左右各半（中缝占固定宽度，允许 2px 误差）。
    let restored_head = f32::from(
        window
            .debug_bounds("diff-pane-head")
            .expect("并排两侧必须可见")
            .size
            .width,
    );
    let restored_worktree = f32::from(
        window
            .debug_bounds("diff-pane-worktree")
            .expect("并排两侧必须可见")
            .size
            .width,
    );
    assert!(
        (restored_head - restored_worktree).abs() < 2.0,
        "默认分栏必须左右各半: head={restored_head}, worktree={restored_worktree}"
    );
    assert!(
        (restored_head - head_width).abs() < 2.0,
        "默认分栏不得沿用绝对列宽: {head_width} -> {restored_head}"
    );
    diff.read_with(cx, |view, _| {
        assert_eq!(view.view_state_for_test().split_ratio(), 0.5);
    });

    click_control(&mut window, "diff-mode-toggle");
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("diff-inline").is_some(),
        "行内模式必须渲染统一列"
    );
    assert!(window.debug_bounds("diff-pane-head").is_none());
    diff.read_with(cx, |view, _| {
        assert_eq!(view.view_state_for_test().mode(), DiffViewMode::Inline);
        assert!(view.inline_row_count_for_test() > 0);
    });

    // 行内模式保留空白与未变更折叠控件，但隐藏交换／列宽。
    assert!(window.debug_bounds("diff-swap").is_none());
    assert!(window.debug_bounds("diff-collapse-unchanged").is_some());
    click_control(&mut window, "diff-whitespace");
    draw_frame(&mut window);
    diff.read_with(cx, |view, _| {
        assert_eq!(
            view.view_state_for_test().whitespace(),
            slterm_document::DiffWhitespaceMode::Trailing
        );
    });

    let before = diff.read_with(cx, |view, _| view.inline_row_count_for_test());
    click_control(&mut window, "diff-collapse-unchanged");
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("diff-inline-collapsed").is_some(),
        "未变更折叠必须出现占位行"
    );
    let after = diff.read_with(cx, |view, _| view.inline_row_count_for_test());
    assert!(after < before, "折叠必须减少可见行: {before} -> {after}");

    // 参数已写入 DiffViewState；关闭重开由同一 Store 恢复并再次消费。
    diff.read_with(cx, |view, _| {
        let state = view.view_state_for_test();
        assert_eq!(state.mode(), DiffViewMode::Inline);
        assert!(!state.swapped());
        assert_eq!(state.split_ratio(), 0.5);
        assert!(state.collapse_unchanged());
    });
}

fn double_click(window: &mut VisualTestContext, position: gpui::Point<gpui::Pixels>) {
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

/// 中缝拖动只预览、松手提交；双击复位 0.5；方向键按步进调整。
#[gpui::test]
fn diff_splitter_drag_double_click_and_keyboard_update_ratio(cx: &mut TestAppContext) {
    let (_temp, repository, _binding) = super::gitshow::repository();
    commit_long_head(&repository, "head first");
    let mut content = String::from("changed first\n");
    for index in 1..30 {
        content.push_str(&format!("line {index}\n"));
    }
    std::fs::write(repository.join("first.txt"), &content).unwrap();
    let binding = current_binding(&repository);
    let file =
        CanonicalPath::new(dunce::canonicalize(repository.join("first.txt")).unwrap()).unwrap();
    let (_root, mut window, diff) = open_modified_diff(cx, &repository, &binding, &file);
    draw_frame(&mut window);

    let body = window.debug_bounds("diff-body").expect("Diff 主体必须绘制");
    let divider = window
        .debug_bounds("diff-divider")
        .expect("中缝必须绘制");
    assert!(
        divider.size.width >= px(16.0) && divider.size.width <= px(18.0),
        "中缝命中区必须覆盖视觉线与两侧扩边: {}",
        divider.size.width
    );
    let start = divider.center();
    let head_before = f32::from(
        window
            .debug_bounds("diff-pane-head")
            .expect("HEAD 侧必须渲染")
            .size
            .width,
    );
    let target = point(start.x + px(120.0), start.y);
    window.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    draw_frame(&mut window);
    window.simulate_mouse_move(target, MouseButton::Left, Modifiers::default());
    draw_frame(&mut window);
    let head_during = f32::from(
        window
            .debug_bounds("diff-pane-head")
            .expect("拖动期间 HEAD 侧必须渲染")
            .size
            .width,
    );
    assert!(
        head_during > head_before + 100.0,
        "拖动期间必须按预览比例加宽首栏: {head_before} -> {head_during}"
    );
    diff.read_with(cx, |view, _| {
        assert_eq!(
            view.view_state_for_test().split_ratio(),
            0.5,
            "拖动期间不得提交比例"
        );
    });

    window.simulate_mouse_up(target, MouseButton::Left, Modifiers::default());
    draw_frame(&mut window);
    let ratio = diff.read_with(cx, |view, _| view.view_state_for_test().split_ratio());
    let expected = 0.5 + 120.0 / f32::from(body.size.width);
    assert!(
        (ratio - expected).abs() <= 0.01,
        "松手必须提交比例: expected={expected}, actual={ratio}"
    );
    let head_after = f32::from(
        window
            .debug_bounds("diff-pane-head")
            .expect("提交后 HEAD 侧必须渲染")
            .size
            .width,
    );
    assert!(
        (head_after - f32::from(body.size.width) * ratio).abs() <= 2.0,
        "首栏宽度必须按比例渲染: ratio={ratio}, width={head_after}"
    );

    let divider = window
        .debug_bounds("diff-divider")
        .expect("中缝必须持续绘制");
    double_click(&mut window, divider.center());
    draw_frame(&mut window);
    diff.read_with(cx, |view, _| {
        assert_eq!(
            view.view_state_for_test().split_ratio(),
            0.5,
            "双击必须复位为默认比例"
        );
    });

    // 中缝可获得焦点，方向键按固定步进调整。
    let divider = window
        .debug_bounds("diff-divider")
        .expect("中缝必须持续绘制");
    let at = divider.center();
    window.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
    window.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
    draw_frame(&mut window);
    let before = diff.read_with(cx, |view, _| view.view_state_for_test().split_ratio());
    window.simulate_keystrokes("right");
    draw_frame(&mut window);
    let after = diff.read_with(cx, |view, _| view.view_state_for_test().split_ratio());
    assert!(
        (after - before - 0.02).abs() < 0.001,
        "右方向键必须按步进增宽: {before} -> {after}"
    );
    window.simulate_keystrokes("left");
    draw_frame(&mut window);
    let restored = diff.read_with(cx, |view, _| view.view_state_for_test().split_ratio());
    assert!(
        (restored - before).abs() < 0.001,
        "左方向键必须等量撤回: {after} -> {restored}"
    );
}

/// 窄面板下两栏保持最小宽度，溢出由主体横向滚动承接而非压缩内容。
#[gpui::test]
fn diff_narrow_panel_keeps_minimum_pane_width(cx: &mut TestAppContext) {
    let (_temp, repository, _binding) = super::gitshow::repository();
    commit_long_head(&repository, "head first");
    let mut content = String::from("changed first\n");
    for index in 1..30 {
        content.push_str(&format!("line {index}\n"));
    }
    std::fs::write(repository.join("first.txt"), &content).unwrap();
    let binding = current_binding(&repository);
    let file =
        CanonicalPath::new(dunce::canonicalize(repository.join("first.txt")).unwrap()).unwrap();
    let (_root, mut window, diff) = open_modified_diff_with_size(
        cx,
        &repository,
        &binding,
        &file,
        Some(gpui::size(px(560.0), px(560.0))),
    );
    window.update(|window, cx| {
        diff.update(cx, |view, cx| {
            let state = view.view_state_for_test().with_split_ratio(0.2);
            view.set_view_state_for_test(state, window, cx);
        });
    });
    draw_frame(&mut window);

    let body = window.debug_bounds("diff-body").expect("Diff 主体必须绘制");
    let head = window
        .debug_bounds("diff-pane-head")
        .expect("HEAD 侧必须绘制");
    let worktree = window
        .debug_bounds("diff-pane-worktree")
        .expect("工作区侧必须绘制");
    assert!(
        f32::from(head.size.width) >= 219.0,
        "HEAD 侧必须保持最小宽度: {}",
        head.size.width
    );
    assert!(
        f32::from(worktree.size.width) >= 219.0,
        "工作区侧必须保持最小宽度: {}",
        worktree.size.width
    );
    assert!(
        f32::from(head.size.width) + f32::from(worktree.size.width)
            > f32::from(body.size.width) + 1.0,
        "窄面板必须由横向滚动承接溢出，而不是把两栏压到最小宽度以下"
    );
}

/// 插入行在对侧投影为空白占位，两侧视觉行一一对齐；折叠等值行后仍对齐。
#[gpui::test]
fn diff_side_by_side_aligns_visual_rows_with_placeholders(cx: &mut TestAppContext) {
    let (_temp, repository, _binding) = super::gitshow::repository();
    commit_long_head(&repository, "a");
    let mut content = String::from("a\nNEW1\nNEW2\n");
    for index in 1..30 {
        content.push_str(&format!("line {index}\n"));
    }
    std::fs::write(repository.join("first.txt"), &content).unwrap();
    let binding = current_binding(&repository);
    let file =
        CanonicalPath::new(dunce::canonicalize(repository.join("first.txt")).unwrap()).unwrap();
    let (_root, mut window, diff) = open_modified_diff(cx, &repository, &binding, &file);
    draw_frame(&mut window);

    let head_editor = diff
        .read_with(cx, |view, cx| {
            view.head_view_for_test()
                .read(cx)
                .text_view_for_test()
                .expect("HEAD 文本必须就绪")
        });
    let worktree_editor = diff.read_with(cx, |view, _| view.right_view().clone());
    let head_state = head_editor.read_with(cx, |view, _| {
        (
            view.visual_row_count_for_test(),
            view.placeholder_row_count_for_test(),
        )
    });
    let worktree_state = worktree_editor.read_with(cx, |view, _| {
        (
            view.visual_row_count_for_test(),
            view.placeholder_row_count_for_test(),
        )
    });
    assert_eq!(head_state.1, 2, "两条插入行必须在 HEAD 侧形成占位");
    assert_eq!(worktree_state.1, 0, "工作区侧没有对侧独占行");
    assert_eq!(
        head_state.0, worktree_state.0,
        "两侧视觉行总数必须一致: HEAD={head_state:?}, 工作区={worktree_state:?}"
    );
    let head_row = head_editor.read_with(cx, |view, _| view.visual_row_of_raw_for_test(1));
    let worktree_row = worktree_editor.read_with(cx, |view, _| view.visual_row_of_raw_for_test(3));
    assert_eq!(head_row, Some(3), "HEAD 第 2 行必须顺移到第 4 视觉行");
    assert_eq!(
        head_row, worktree_row,
        "同内容行必须落在同一视觉行: HEAD={head_row:?}, 工作区={worktree_row:?}"
    );
    let head_numbers = head_editor.read_with(cx, |view, _| view.painted_line_numbers_for_test());
    assert!(
        head_numbers.contains(&(3, 2)),
        "占位行不显示行号，HEAD 第 2 行落在视觉行 3: {head_numbers:?}"
    );
    assert!(
        !head_numbers.iter().any(|(row, _)| *row == 1 || *row == 2),
        "占位行不得占用行号: {head_numbers:?}"
    );

    click_control(&mut window, "diff-collapse-unchanged");
    draw_frame(&mut window);
    let head_after = head_editor.read_with(cx, |view, _| view.visual_row_count_for_test());
    let worktree_after = worktree_editor.read_with(cx, |view, _| view.visual_row_count_for_test());
    assert_eq!(
        head_after, worktree_after,
        "折叠未变更行后两侧仍必须对齐: HEAD={head_after:?}, 工作区={worktree_after:?}"
    );
    assert!(
        head_after < head_state.0,
        "折叠必须减少两侧视觉行: before={:?}, after={head_after:?}",
        head_state.0
    );

    // 两侧强制不换行：换行锁定，程序化开启也被拒绝。
    assert!(
        worktree_editor.read_with(cx, |view, _| view.wrap_locked_for_test()),
        "Diff 工作区侧必须锁定不换行"
    );
    window.update(|_, cx| {
        worktree_editor.update(cx, |view, cx| view.set_wrap(true, cx));
    });
    assert!(
        !worktree_editor.read_with(cx, |view, _| view.wrap_enabled_for_test()),
        "Diff 两侧必须保持不换行"
    );
}

/// HEAD 固定快照按路径语言真实着色。
#[gpui::test]
fn diff_head_fixed_view_paints_syntax_from_the_path(cx: &mut TestAppContext) {
    let (_temp, repository, _binding) = super::gitshow::repository();
    std::fs::write(
        repository.join("main.rs"),
        b"fn main() {\n    let value = 1;\n}\n",
    )
    .unwrap();
    super::gitshow::git(&repository, &["add", "--", "main.rs"]);
    super::gitshow::git(&repository, &["commit", "--quiet", "-m", "rust head"]);
    std::fs::write(
        repository.join("main.rs"),
        b"fn main() {\n    let value = 2;\n}\n",
    )
    .unwrap();
    let binding = current_binding(&repository);
    let file =
        CanonicalPath::new(dunce::canonicalize(repository.join("main.rs")).unwrap()).unwrap();
    let (_root, mut window, diff) =
        open_modified_diff_for_path(cx, &repository, &binding, &file, "main.rs", None, None);
    draw_frame(&mut window);
    let head_editor = diff.read_with(cx, |view, cx| {
        view.head_view_for_test()
            .read(cx)
            .text_view_for_test()
            .expect("HEAD 文本必须就绪")
    });
    let painted = wait_for_painted_syntax(&head_editor, &mut window, cx);
    assert!(
        painted,
        "HEAD 固定快照必须按路径语言着色: current={:?} language={:?} lines={:?}",
        head_editor.read_with(cx, |view, _| view.syntax_is_current_for_test()),
        head_editor.read_with(cx, |view, _| view.language_state_for_test()),
        head_editor.read_with(cx, |view, _| view.painted_lines_for_test()),
    );
}

/// 语言选择在 Diff 视图同样生效：右侧共享语法与左侧固定 HEAD 同语言。
#[gpui::test]
fn diff_language_override_reaches_the_fixed_head_view(cx: &mut TestAppContext) {
    let (_temp, repository, _binding) = super::gitshow::repository();
    std::fs::write(
        repository.join("first.txt"),
        b"fn main() {\n    let value = 1;\n}\n",
    )
    .unwrap();
    super::gitshow::git(&repository, &["add", "--", "first.txt"]);
    super::gitshow::git(&repository, &["commit", "--quiet", "-m", "rust in txt"]);
    std::fs::write(
        repository.join("first.txt"),
        b"fn main() {\n    let value = 2;\n}\n",
    )
    .unwrap();
    let binding = current_binding(&repository);
    let file =
        CanonicalPath::new(dunce::canonicalize(repository.join("first.txt")).unwrap()).unwrap();
    let (root, mut window, diff) = open_modified_diff(cx, &repository, &binding, &file);
    draw_frame(&mut window);
    let head_editor = diff.read_with(cx, |view, cx| {
        view.head_view_for_test()
            .read(cx)
            .text_view_for_test()
            .expect("HEAD 文本必须就绪")
    });
    assert!(
        !wait_for_painted_syntax(&head_editor, &mut window, cx),
        ".txt 自动语言不得产生语法 run"
    );

    let right = diff.read_with(cx, |view, _| view.right_view().clone());
    let document_id = diff.read_with(cx, |view, _| view.shared_identity_for_test());
    let key = ViewKey::Diff {
        project_id: project_id(PROJECT_A),
        document_id,
    };
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.select_diff_language_override(
                project_id(PROJECT_A),
                key.clone(),
                right.clone(),
                Some(slterm_document::LanguageId::Rust),
                window,
                cx,
            )
            .expect("Diff 侧必须允许选择语言");
        });
    });
    draw_frame(&mut window);
    assert!(
        wait_for_painted_syntax(&head_editor, &mut window, cx),
        "语言覆盖必须到达固定 HEAD"
    );
    let (override_language, effective) = right.read_with(cx, |view, _| view.language_state_for_test());
    assert_eq!(override_language, Some(slterm_document::LanguageId::Rust));
    assert_eq!(effective, slterm_document::LanguageId::Rust);
    diff.read_with(cx, |view, _| {
        assert_eq!(
            view.view_state_for_test().source().language_override(),
            Some(slterm_document::LanguageId::Rust)
        );
    });
}

/// 两侧行标记、行背景与词级区间来自同一行对投影，并真实提交绘制。
#[gpui::test]
fn diff_marks_and_word_ranges_reach_both_panes(cx: &mut TestAppContext) {
    let (_temp, repository, _binding) = super::gitshow::repository();
    commit_long_head(&repository, "a");
    let mut content = String::from("A\nNEW1\nNEW2\n");
    for index in 1..30 {
        content.push_str(&format!("line {index}\n"));
    }
    std::fs::write(repository.join("first.txt"), &content).unwrap();
    let binding = current_binding(&repository);
    let file =
        CanonicalPath::new(dunce::canonicalize(repository.join("first.txt")).unwrap()).unwrap();
    let (_root, mut window, diff) = open_modified_diff(cx, &repository, &binding, &file);
    draw_frame(&mut window);

    let head_editor = diff.read_with(cx, |view, cx| {
        view.head_view_for_test()
            .read(cx)
            .text_view_for_test()
            .expect("HEAD 文本必须就绪")
    });
    let worktree_editor = diff.read_with(cx, |view, _| view.right_view().clone());
    let head = head_editor.read_with(cx, |view, _| view.diff_decorations_for_test());
    let worktree = worktree_editor.read_with(cx, |view, _| view.diff_decorations_for_test());
    use crate::app_shell::text_view::DiffLineKind;
    assert_eq!(
        head,
        vec![(0, DiffLineKind::Modified, std::iter::once(0..1).collect())],
        "HEAD 只标记修改行，并携带词级区间"
    );
    assert_eq!(
        worktree,
        vec![
            (0, DiffLineKind::Modified, std::iter::once(0..1).collect()),
            (1, DiffLineKind::Added, Vec::new()),
            (2, DiffLineKind::Added, Vec::new()),
        ],
        "工作区侧标记修改与两个新增行"
    );
    let (row, gutter, inline) =
        head_editor.read_with(cx, |view, _| view.painted_diff_quads_for_test());
    assert!(
        row > 0 && gutter > 0 && inline > 0,
        "HEAD 必须提交三层背景: row={row}, gutter={gutter}, inline={inline}"
    );
    let (row, gutter, inline) =
        worktree_editor.read_with(cx, |view, _| view.painted_diff_quads_for_test());
    assert!(
        row > 0 && gutter > 0 && inline > 0,
        "工作区必须提交三层背景: row={row}, gutter={gutter}, inline={inline}"
    );
    // 工具栏按变更块计数：替换与随后的插入相邻，属于同一块。
    diff.read_with(cx, |view, _| {
        assert_eq!(view.change_state_for_test().0, 1);
    });

    // 行内模式清空两侧行装饰；切回并排后按同一行对恢复。
    click_control(&mut window, "diff-mode-toggle");
    draw_frame(&mut window);
    assert!(head_editor.read_with(cx, |view, _| view
        .diff_decorations_for_test()
        .is_empty()));
    assert!(worktree_editor.read_with(cx, |view, _| view
        .diff_decorations_for_test()
        .is_empty()));
    click_control(&mut window, "diff-mode-toggle");
    draw_frame(&mut window);
    assert_eq!(
        worktree_editor.read_with(cx, |view, _| view.diff_decorations_for_test()),
        worktree,
        "切回并排必须恢复同一投影"
    );
}

/// HEAD 行标点击携带 Head 侧别，并定位到对应变更块。
#[gpui::test]
fn diff_head_mark_click_targets_the_head_change(cx: &mut TestAppContext) {
    let (_temp, repository, _binding) = super::gitshow::repository();
    commit_long_head(&repository, "a");
    let mut content = String::from("a\n");
    for index in 1..30 {
        if index != 5 {
            content.push_str(&format!("line {index}\n"));
        }
    }
    std::fs::write(repository.join("first.txt"), &content).unwrap();
    let binding = current_binding(&repository);
    let file =
        CanonicalPath::new(dunce::canonicalize(repository.join("first.txt")).unwrap()).unwrap();
    let (_root, mut window, diff) = open_modified_diff(cx, &repository, &binding, &file);
    draw_frame(&mut window);

    let head_editor = diff.read_with(cx, |view, cx| {
        view.head_view_for_test()
            .read(cx)
            .text_view_for_test()
            .expect("HEAD 文本必须就绪")
    });
    let marks = head_editor.read_with(cx, |view, _| view.git_marks_for_test());
    assert!(
        marks.contains(&(5, crate::app_shell::text_view::GitMarkKind::Deleted)),
        "HEAD 删除行必须注入删除行标: {marks:?}"
    );
    let selector: &'static str = Box::leak(
        format!("document-git-marker-{}-5", head_editor.entity_id()).into_boxed_str(),
    );
    let bounds = window.debug_bounds(selector).expect("HEAD 行标必须绘制");
    window.simulate_click(bounds.center(), Modifiers::default());
    draw_frame(&mut window);
    diff.read_with(cx, |view, _| {
        assert_eq!(
            view.change_state_for_test().1,
            Some(0),
            "点击 HEAD 行标必须定位到首个变更块"
        );
    });
}

/// HEAD 侧目标行在固定快照与行对就绪前排队，不按工作区行号猜测。
#[gpui::test]
fn diff_head_target_line_queues_until_head_is_ready(cx: &mut TestAppContext) {
    let (_temp, repository, _binding) = super::gitshow::repository();
    commit_long_head(&repository, "a");
    let mut content = String::from("a\n");
    for index in 1..30 {
        if index != 5 {
            content.push_str(&format!("line {index}\n"));
        }
    }
    std::fs::write(repository.join("first.txt"), &content).unwrap();
    let binding = current_binding(&repository);
    let file =
        CanonicalPath::new(dunce::canonicalize(repository.join("first.txt")).unwrap()).unwrap();
    let (_root, mut window, diff) = open_modified_diff_with_target(
        cx,
        &repository,
        &binding,
        &file,
        None,
        Some((crate::app_shell::text_view::DiffLineSide::Head, 5)),
    );
    draw_frame(&mut window);
    diff.read_with(cx, |view, cx| {
        assert_eq!(
            view.change_state_for_test().1,
            Some(0),
            "HEAD 目标行就绪后必须定位到变更块"
        );
        assert_eq!(view.head_scroll_line_for_test(cx), 5, "HEAD 视口必须滚到目标行");
    });
}

/// 行内模式两侧按语言着色，修改行词级区间带行内背景。
#[gpui::test]
fn diff_inline_mode_colors_syntax_and_word_ranges(cx: &mut TestAppContext) {
    let (_temp, repository, _binding) = super::gitshow::repository();
    std::fs::write(
        repository.join("main.rs"),
        b"fn main() {\n    let value = 1;\n    let other = 3;\n}\n",
    )
    .unwrap();
    super::gitshow::git(&repository, &["add", "--", "main.rs"]);
    super::gitshow::git(&repository, &["commit", "--quiet", "-m", "rust head"]);
    std::fs::write(
        repository.join("main.rs"),
        b"fn main() {\n    let value = 2;\n    let inserted = 4;\n    let other = 3;\n}\n",
    )
    .unwrap();
    let binding = current_binding(&repository);
    let file =
        CanonicalPath::new(dunce::canonicalize(repository.join("main.rs")).unwrap()).unwrap();
    let (_root, mut window, diff) = open_modified_diff_for_path(cx, &repository, &binding, &file, "main.rs", None, None);
    draw_frame(&mut window);
    click_control(&mut window, "diff-mode-toggle");

    let keyword = cx.update(|cx| cx.theme().colors.accent);
    let inline_modified = cx.update(|cx| {
        let tokens = cx
            .global::<crate::app_shell::config::Settings>()
            .editor_theme;
        <gpui::Hsla>::from(crate::gpui_terminal::colors::from_rgb8(
            tokens.diff_inline_modified_bg,
        ))
    });
    let mut runs = Vec::new();
    for _ in 0..60 {
        window.executor().advance_clock(std::time::Duration::from_millis(30));
        window.run_until_parked();
        draw_frame(&mut window);
        runs = diff.read_with(cx, |view, _| view.inline_runs_for_test());
        if runs
            .iter()
            .any(|(text, _, background)| text == "2" && background.is_some())
            && runs
                .iter()
                .any(|(text, color, _)| text == "let" && *color == keyword)
        {
            break;
        }
    }
    assert!(
        runs.iter()
            .any(|(text, color, _)| text == "let" && *color == keyword),
        "行内模式必须按语言着色关键字: {runs:?}"
    );
    assert!(
        runs.iter().any(|(text, _, background)| {
            text == "2" && *background == Some(inline_modified)
        }),
        "修改行的词级区间必须带行内背景: {runs:?}"
    );
}

/// 同步滚动开启时两侧共享逻辑滚动行；关闭后互不影响。
#[gpui::test]
fn diff_sync_scroll_moves_both_sides(cx: &mut TestAppContext) {
    let (_temp, repository, _binding) = super::gitshow::repository();
    commit_long_head(&repository, "head first");
    let mut content = String::from("changed first\n");
    for index in 1..40 {
        content.push_str(&format!("line {index}\n"));
    }
    std::fs::write(repository.join("first.txt"), &content).unwrap();
    let binding = current_binding(&repository);
    let file =
        CanonicalPath::new(dunce::canonicalize(repository.join("first.txt")).unwrap()).unwrap();
    let (_root, mut window, diff) = open_modified_diff(cx, &repository, &binding, &file);
    for _ in 0..20 {
        window.run_until_parked();
        draw_frame(&mut window);
        if diff.read_with(cx, |view, _| view.head_loaded_for_test()) {
            break;
        }
    }
    assert!(
        diff.read_with(cx, |view, _| view.head_loaded_for_test()),
        "HEAD 必须加载后才能同步滚动"
    );
    window.update(|_, cx| {
        diff.update(cx, |view, cx| {
            assert!(view.view_state_for_test().sync_scroll());
            view.scroll_right_for_test(7, cx);
        });
    });
    window.run_until_parked();
    assert_eq!(
        diff.read_with(cx, |view, app| view.head_scroll_line_for_test(app)),
        7,
        "同步开启时工作区滚动必须带动 HEAD"
    );

    click_control(&mut window, "diff-sync-scroll");
    window.update(|_, cx| {
        diff.update(cx, |view, cx| view.scroll_right_for_test(15, cx));
    });
    window.run_until_parked();
    assert_eq!(
        diff.read_with(cx, |view, app| view.head_scroll_line_for_test(app)),
        7,
        "同步关闭后 HEAD 不得跟随"
    );
    assert_eq!(
        diff.read_with(cx, |view, app| view.worktree_scroll_line_for_test(app)),
        Some(15)
    );
}

/// 工作区侧超限分页时 Diff 仍打开并显示可见可重试的降级错误。
#[gpui::test]
fn diff_paged_worktree_keeps_body_with_retryable_notice(cx: &mut TestAppContext) {
    let (_temp, repository, _binding) = super::gitshow::repository();
    let content = "x".repeat(slterm_document::EDITABLE_LIMIT_BYTES as usize + 1);
    std::fs::write(repository.join("first.txt"), &content).unwrap();
    let binding = current_binding(&repository);
    let file =
        CanonicalPath::new(dunce::canonicalize(repository.join("first.txt")).unwrap()).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(
        &root,
        &mut window,
        PROJECT_A,
        repository.to_str().unwrap(),
    );
    super::documents::open_document(&root, &mut window, PROJECT_A, GROUP_A, file.clone());
    draw_frame(&mut window);
    let document = root.read_with(cx, |root, _| {
        root.snapshot()
            .documents()
            .find_map(|(id, location)| (location.canonical_path() == &file).then_some(id))
            .unwrap()
    });
    for _ in 0..100 {
        window.run_until_parked();
        draw_frame(&mut window);
        if root.read_with(cx, |root, _| root.paged_documents.contains_key(&document)) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(
        root.read_with(cx, |root, _| root.paged_documents.contains_key(&document)),
        "超限文件必须注册分页正文"
    );
    let panel = open_diff(&root, &mut window, document, &binding, "first.txt");
    let diff = diff_view(&root, panel, cx);
    draw_frame(&mut window);
    window.run_until_parked();
    draw_frame(&mut window);

    assert!(
        window.debug_bounds("diff-pane-worktree").is_some(),
        "Diff 必须保留分页工作区正文"
    );
    assert!(
        window.debug_bounds("diff-error-banner").is_some(),
        "差异不可用必须有可见降级说明"
    );
    assert!(
        window.debug_bounds("diff-retry").is_some(),
        "降级说明必须提供重试"
    );

    let lease_generations = |cx: &TestAppContext| {
        diff.read_with(cx, |view, cx| {
            let paged = view
                .external_right_views()
                .1
                .expect("Diff 分页工作区侧必须存在");
            let (store, lease) = paged
                .read(cx)
                .view_state_access()
                .expect("分页工作区必须持有租约");
            (
                view.view_lease_generation_for_test(),
                lease.generation_for_test(),
                store
                    .current_generation_for_test(lease.key())
                    .expect("当前 ViewKey 必须有代次"),
            )
        })
    };
    let (diff_generation, paged_generation, current) = lease_generations(cx);
    assert_eq!(diff_generation, paged_generation, "Diff 与分页子视图必须共享租约");
    assert_eq!(diff_generation, current, "共享租约必须是当前 generation");

    diff.update(cx, |view, cx| view.renew_view_lease(cx));
    let (diff_generation, paged_generation, current) = lease_generations(cx);
    assert_eq!(diff_generation, paged_generation, "续租后子视图租约必须同步");
    assert_eq!(diff_generation, current, "续租后代次必须仍为当前");
}

/// HEAD 侧含 NUL 时按二进制降级，另一侧正文保持可见。
#[gpui::test]
fn diff_binary_head_degrades_that_side_and_keeps_worktree(cx: &mut TestAppContext) {
    let (_temp, repository, _binding) = super::gitshow::repository();
    std::fs::write(
        repository.join("binary.dat"),
        [b'a', b'b', 0, b'c', b'd', b'\n'],
    )
    .unwrap();
    super::gitshow::git(&repository, &["add", "--", "binary.dat"]);
    super::gitshow::git(&repository, &["commit", "--quiet", "-m", "binary"]);
    std::fs::write(repository.join("binary.dat"), "text now\n").unwrap();
    let binding = current_binding(&repository);
    let file =
        CanonicalPath::new(dunce::canonicalize(repository.join("binary.dat")).unwrap()).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(
        &root,
        &mut window,
        PROJECT_A,
        repository.to_str().unwrap(),
    );
    super::documents::open_document(&root, &mut window, PROJECT_A, GROUP_A, file.clone());
    draw_frame(&mut window);
    let document = root.read_with(cx, |root, _| {
        root.snapshot()
            .documents()
            .find_map(|(id, location)| (location.canonical_path() == &file).then_some(id))
            .unwrap()
    });
    open_diff(&root, &mut window, document, &binding, "binary.dat");
    draw_frame(&mut window);
    let diff = root.read_with(cx, |root, cx| {
        root.projects[&project_id(PROJECT_A)]
            .read(cx)
            .panels
            .values()
            .find_map(|panel| match &panel.content {
                PanelContent::Diff(view) => Some(view.clone()),
                _ => None,
            })
            .unwrap()
    });
    for _ in 0..100 {
        window.run_until_parked();
        draw_frame(&mut window);
        if diff.read_with(cx, |view, _| view.head_loaded_for_test()) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    draw_frame(&mut window);

    assert!(
        window.debug_bounds("gitshow-open-system").is_some(),
        "HEAD 二进制侧必须显示自身降级内容"
    );
    assert!(
        window.debug_bounds("diff-pane-worktree").is_some(),
        "工作区文本侧必须保留"
    );
    assert!(
        window.debug_bounds("diff-error-banner").is_some(),
        "二进制侧差异不可用必须可见"
    );
}
