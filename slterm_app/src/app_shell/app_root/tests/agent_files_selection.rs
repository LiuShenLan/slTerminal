//! Agent 文件树多选裁剪与当前行同步测试。

use super::agent_files_ops::{
    click, custom_root, open_agent_files_view, right_click, wait_for_bounds, wait_for_row,
};
use super::*;

fn ctrl_click(window: &mut VisualTestContext, selector: &'static str) {
    let bounds = window
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("缺少 Ctrl 点击目标: {selector}"));
    window.simulate_click(
        bounds.center(),
        Modifiers {
            control: true,
            ..Default::default()
        },
    );
    draw_frame(window);
}

/// 过滤隐藏根后裁剪多选，并把当前行同步到剩余可见成员。
#[gpui::test]
fn agent_files_filter_prunes_multi_selection_and_syncs_current_row(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let alpha_dir = temp.path().join("alpha");
    let beta_dir = temp.path().join("beta");
    let project_root = temp.path().join("project");
    for dir in [&alpha_dir, &beta_dir, &project_root] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(alpha_dir.join("a.txt"), "a\n").unwrap();
    std::fs::write(beta_dir.join("b.txt"), "b\n").unwrap();
    let alpha = custom_root(41, "Alpha", &alpha_dir, true, false);
    let beta = custom_root(42, "Beta", &beta_dir, true, false);
    let canonical =
        |path: std::path::PathBuf| CanonicalPath::new(dunce::canonicalize(path).unwrap()).unwrap();
    let a = canonical(alpha_dir.join("a.txt"));
    let b = canonical(beta_dir.join("b.txt"));
    let (root, mut window, _) = open_root(cx);
    add_project(
        &root,
        &mut window,
        PROJECT_A,
        project_root.to_str().unwrap(),
    );
    root.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(Vec::new());
        root.replace_custom_agent_roots_for_test(vec![alpha, beta]);
    });
    let view = open_agent_files_view(&root, &mut window, cx);
    wait_for_bounds(&mut window, "agent-files-root-0");
    wait_for_bounds(&mut window, "agent-files-root-1");
    let row_a = wait_for_row(&mut window, 0, "a.txt");
    let row_b = wait_for_row(&mut window, 1, "b.txt");
    let a_selector = Box::leak(format!("agent-files-row-0-{row_a}-a.txt").into_boxed_str());
    let b_selector = Box::leak(format!("agent-files-row-1-{row_b}-b.txt").into_boxed_str());

    click(&mut window, a_selector);
    ctrl_click(&mut window, a_selector);
    ctrl_click(&mut window, b_selector);
    view.read_with(cx, |view, _| {
        assert_eq!(
            view.agent_files_multi_selection_for_test(),
            vec![a.clone(), b.clone()]
        );
        assert_eq!(view.agent_files_selected_path_for_test(), Some(b.clone()));
    });

    // 右键集合内 a 行保留多选并把当前行切到 a；过滤隐藏 Alpha 后应同步到 b。
    right_click(&mut window, a_selector);
    window.simulate_keystrokes("escape");
    draw_frame(&mut window);
    view.update(cx, |view, cx| view.agent_files_set_filter("beta", cx));
    draw_frame(&mut window);
    view.read_with(cx, |view, _| {
        let selection = view.agent_files_multi_selection_for_test();
        assert_eq!(
            selection,
            vec![b.clone()],
            "隐藏根成员必须裁剪: {selection:?}"
        );
        assert_eq!(
            view.agent_files_selected_path_for_test(),
            Some(b.clone()),
            "裁剪后当前行必须同步到剩余可见成员"
        );
    });
}
