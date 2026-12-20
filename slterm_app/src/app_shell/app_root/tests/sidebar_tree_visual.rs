//! 侧栏树行布局：缩进、列对齐、折叠指示、辅助线与行内新建深度。

use gpui::px;

use super::agent_files_ops::{
    click, custom_root, draw, open_agent_files_view, right_click, wait_for_bounds, wait_for_row,
};
use super::explorer::{click_visible, open_explorer, open_row_menu, wait_explorer};
use super::*;

fn bounds(window: &mut VisualTestContext, selector: &'static str) -> gpui::Bounds<gpui::Pixels> {
    window
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("缺少调试元素: {selector}"))
}

fn assert_px_close(actual: gpui::Pixels, expected: gpui::Pixels, label: &str) {
    assert!(
        (actual - expected).abs() < px(0.6),
        "{label}: actual={actual:?} expected={expected:?}"
    );
}

/// Explorer：行高结构、chevron/图标/名称列对齐、深度 8px 缩进与常显辅助线。
#[gpui::test]
fn explorer_tree_rows_align_columns_and_render_indent_guides(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("layout");
    std::fs::create_dir_all(project.join("docs")).unwrap();
    std::fs::write(project.join("note.txt"), "body\n").unwrap();
    std::fs::write(project.join("docs").join("deep.txt"), "deep\n").unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, project.to_str().unwrap());
    let explorer = open_explorer(&root, &mut window, cx);
    wait_explorer(&mut window);
    click_visible(&mut window, "explorer-row-docs");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        wait_explorer(&mut window);
        if window.debug_bounds("explorer-row-docs/deep.txt").is_some() {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "目录必须展开");
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    draw_frame(&mut window);

    let row = bounds(&mut window, "explorer-row-note.txt");
    let chevron = bounds(&mut window, "explorer-chevron-note.txt");
    let icon = bounds(&mut window, "explorer-icon-note.txt");
    let label = bounds(&mut window, "explorer-label-note.txt");
    assert_px_close(chevron.origin.x - row.origin.x, px(8.0), "基础内边距");
    assert_px_close(chevron.size.width, px(16.0), "chevron 列宽");
    assert_px_close(
        icon.origin.x - chevron.origin.x,
        px(16.0),
        "图标列紧接 chevron",
    );
    assert_px_close(icon.size.width, px(16.0), "图标列宽");
    assert_px_close(label.origin.x - icon.origin.x, px(20.0), "图标 16 + 间距 4");

    let docs_chevron = bounds(&mut window, "explorer-chevron-docs");
    let docs_icon = bounds(&mut window, "explorer-icon-docs");
    let docs_label = bounds(&mut window, "explorer-label-docs");
    assert_px_close(
        docs_chevron.origin.x,
        chevron.origin.x,
        "同深度 chevron 对齐",
    );
    assert_px_close(docs_icon.origin.x, icon.origin.x, "同深度图标对齐");
    assert_px_close(docs_label.origin.x, label.origin.x, "同深度名称对齐");

    let deep_row = bounds(&mut window, "explorer-row-docs/deep.txt");
    let deep_chevron = bounds(&mut window, "explorer-chevron-docs/deep.txt");
    let deep_label = bounds(&mut window, "explorer-label-docs/deep.txt");
    assert_px_close(
        deep_chevron.origin.x - docs_chevron.origin.x,
        px(8.0),
        "深度缩进步长",
    );
    assert_px_close(
        deep_label.origin.x - docs_label.origin.x,
        px(8.0),
        "名称深度缩进",
    );
    assert_px_close(deep_chevron.size.width, px(16.0), "深层 chevron 列宽");

    let guide = bounds(&mut window, "explorer-guide-docs/deep.txt-guide-0");
    assert_px_close(
        guide.origin.x - deep_row.origin.x,
        px(16.0),
        "辅助线位于祖先 chevron 列中心",
    );
    assert_px_close(guide.size.width, px(1.0), "辅助线宽 1px");
    assert_px_close(guide.size.height, deep_row.size.height, "辅助线贯穿整行");
    assert!(
        window.debug_bounds("explorer-guide-docs-guide-0").is_none(),
        "顶层行没有祖先辅助线"
    );

    open_row_menu(&mut window, "explorer-row-note.txt");
    click_visible(&mut window, "explorer-menu-rename");
    draw_frame(&mut window);
    let rename = bounds(&mut window, "explorer-rename-input");
    assert_px_close(
        rename.origin.x - icon.origin.x,
        px(16.0),
        "重命名原位紧接图标列",
    );
    window.update(|_, cx| {
        explorer.update(cx, |view, cx| view.explorer_cancel_inline_edit(cx));
    });
}

/// Agent Files：根行深度 0、子项深度 1、chevron/图标/名称对齐与辅助线；根行保留 logo 槽。
#[gpui::test]
fn agent_files_tree_rows_share_depth_layout_and_guides(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let agent_dir = temp.path().join("layout-root");
    std::fs::create_dir_all(agent_dir.join("box")).unwrap();
    std::fs::write(agent_dir.join("box").join("inner.txt"), "inner\n").unwrap();
    std::fs::write(agent_dir.join("note.txt"), "body\n").unwrap();
    let custom = custom_root(11, "Layout", &agent_dir, true, false);
    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(Vec::new());
        root.replace_custom_agent_roots_for_test(vec![custom]);
    });
    let view = open_agent_files_view(&root, &mut window, cx);
    wait_for_bounds(&mut window, "agent-files-root-0");
    wait_for_row(&mut window, 0, "note.txt");
    draw(&mut window);

    let root_row = bounds(&mut window, "agent-files-root-0");
    let root_chevron = bounds(&mut window, "agent-files-chevron-root-0");
    let root_icon = bounds(&mut window, "agent-files-icon-root-0");
    let root_label = bounds(&mut window, "agent-files-root-label-0");
    assert_px_close(
        root_chevron.origin.x - root_row.origin.x,
        px(8.0),
        "根行基础内边距",
    );
    assert_px_close(
        root_icon.origin.x - root_chevron.origin.x,
        px(16.0),
        "根行 logo 列",
    );
    assert_px_close(
        root_label.origin.x - root_icon.origin.x,
        px(20.0),
        "根行名称起点",
    );
    assert_px_close(root_icon.size.width, px(16.0), "根行 logo 列宽");

    let box_row = bounds(&mut window, "agent-files-row-0-0-box");
    let box_chevron = bounds(&mut window, "agent-files-chevron-0-0");
    let box_icon = bounds(&mut window, "agent-files-icon-0-0");
    let box_label = bounds(&mut window, "agent-files-label-0-0");
    let note_icon = bounds(&mut window, "agent-files-icon-0-1");
    let note_label = bounds(&mut window, "agent-files-label-0-1");
    assert_px_close(
        box_chevron.origin.x - box_row.origin.x,
        px(16.0),
        "根下子项 depth=1",
    );
    assert_px_close(
        box_icon.origin.x - box_chevron.origin.x,
        px(16.0),
        "子项图标列",
    );
    assert_px_close(
        box_label.origin.x - box_icon.origin.x,
        px(20.0),
        "子项名称起点",
    );
    assert_px_close(note_icon.origin.x, box_icon.origin.x, "文件/目录图标列对齐");
    assert_px_close(note_label.origin.x, box_label.origin.x, "文件/目录名称对齐");

    let guide = bounds(&mut window, "agent-files-guide-0-0-guide-0");
    assert_px_close(
        guide.origin.x - box_row.origin.x,
        px(16.0),
        "根行辅助线位置",
    );
    assert_px_close(guide.size.height, box_row.size.height, "辅助线贯穿行高");
    assert!(
        window
            .debug_bounds("agent-files-guide-root-0-guide-0")
            .is_none(),
        "根行自身没有祖先辅助线"
    );

    click(&mut window, "agent-files-row-0-0-box");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        draw(&mut window);
        if window
            .debug_bounds("agent-files-row-0-1-inner.txt")
            .is_some()
        {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "Agent 目录必须展开");
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    let inner_label = bounds(&mut window, "agent-files-label-0-1");
    assert_px_close(
        inner_label.origin.x - box_label.origin.x,
        px(8.0),
        "Agent 深度缩进",
    );
    assert!(
        window
            .debug_bounds("agent-files-guide-0-1-guide-0")
            .is_some()
            && window
                .debug_bounds("agent-files-guide-0-1-guide-1")
                .is_some(),
        "深度 2 行必须绘制两层辅助线"
    );

    right_click(&mut window, "agent-files-row-0-0-box");
    click(&mut window, "agent-files-menu-rename");
    draw(&mut window);
    let rename = bounds(&mut window, "agent-files-menu-input");
    assert_px_close(
        rename.origin.x - box_icon.origin.x,
        px(16.0),
        "Agent 重命名原位紧接图标列",
    );
    window.update(|_, cx| {
        view.update(cx, |view, cx| view.agent_files_cancel_inline_input(cx));
    });
}

/// 行内新建输入按目标目录子项层级缩进（两树根与嵌套目录均覆盖）。
#[gpui::test]
fn inline_create_rows_align_with_target_directory_depth(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("inline-explorer");
    let docs = project.join("docs");
    std::fs::create_dir_all(&docs).unwrap();
    std::fs::write(docs.join("keep.txt"), "x\n").unwrap();
    let agent_dir = temp.path().join("inline-agent");
    std::fs::create_dir_all(agent_dir.join("box")).unwrap();
    std::fs::write(agent_dir.join("box").join("keep.txt"), "x\n").unwrap();
    let custom = custom_root(12, "Inline", &agent_dir, true, false);
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, project.to_str().unwrap());
    root.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(Vec::new());
        root.replace_custom_agent_roots_for_test(vec![custom]);
    });
    let explorer = open_explorer(&root, &mut window, cx);
    wait_explorer(&mut window);

    let docs_row = bounds(&mut window, "explorer-row-docs");
    open_row_menu(&mut window, "explorer-row-docs");
    click_visible(&mut window, "explorer-menu-new-file");
    draw_frame(&mut window);
    let inline = bounds(&mut window, "explorer-inline-create");
    assert_px_close(
        inline.origin.x - docs_row.origin.x,
        px(16.0),
        "Explorer 嵌套目录新建深度 1",
    );
    window.update(|_, cx| {
        explorer.update(cx, |view, cx| view.explorer_cancel_inline_edit(cx));
    });
    draw_frame(&mut window);
    click_visible(&mut window, "explorer-header-new");
    click_visible(&mut window, "explorer-menu-new-file");
    draw_frame(&mut window);
    let inline = bounds(&mut window, "explorer-inline-create");
    assert_px_close(
        inline.origin.x - docs_row.origin.x,
        px(8.0),
        "Explorer 项目根新建深度 0",
    );
    window.update(|_, cx| {
        explorer.update(cx, |view, cx| view.explorer_cancel_inline_edit(cx));
    });

    let view = open_agent_files_view(&root, &mut window, cx);
    wait_for_bounds(&mut window, "agent-files-root-0");
    wait_for_row(&mut window, 0, "box");
    draw(&mut window);
    let root_row = bounds(&mut window, "agent-files-root-0");
    right_click(&mut window, "agent-files-root-0");
    click(&mut window, "agent-files-menu-new-file");
    draw(&mut window);
    let inline = bounds(&mut window, "agent-files-menu-input");
    assert_px_close(
        inline.origin.x - root_row.origin.x,
        px(16.0),
        "Agent 根下新建深度 1",
    );
    window.update(|_, cx| {
        view.update(cx, |view, cx| view.agent_files_cancel_inline_input(cx));
    });
    draw(&mut window);
    right_click(&mut window, "agent-files-row-0-0-box");
    click(&mut window, "agent-files-menu-new-file");
    draw(&mut window);
    let inline = bounds(&mut window, "agent-files-menu-input");
    assert_px_close(
        inline.origin.x - root_row.origin.x,
        px(24.0),
        "Agent 嵌套目录新建深度 2",
    );
}
