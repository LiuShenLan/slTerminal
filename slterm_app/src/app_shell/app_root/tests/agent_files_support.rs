//! Agent 基础配置页与 Agent 文件树操作：从真实页面/树菜单进入生产链。

use std::sync::{Arc, Mutex};

use gpui::{Modifiers, MouseButton};
use slterm_settings::{AgentFilesConfig, AgentRoot};
use slterm_workspace::SideViewId;

use super::*;
use crate::app_shell::app_root::settings_agents;
use crate::app_shell::file_operation_service::RecycleBin;

fn root_id(seed: u8) -> slterm_settings::AgentRootId {
    let mut bytes = *uuid::Uuid::now_v7().as_bytes();
    bytes[15] ^= seed;
    slterm_settings::AgentRootId::from_bytes(bytes).unwrap()
}

pub(super) fn custom_root(
    seed: u8,
    name: &str,
    path: &std::path::Path,
    write: bool,
    terminal: bool,
) -> AgentRoot {
    AgentRoot::custom(
        root_id(seed),
        name.to_owned(),
        path.to_string_lossy().into_owned(),
    )
    .unwrap()
    .with_capabilities(slterm_settings::AgentRootCapabilities { write, terminal })
}

#[derive(Default)]
struct TestRecycleBin {
    deleted: Mutex<Vec<std::path::PathBuf>>,
}

impl RecycleBin for TestRecycleBin {
    fn send_to_recycle_bin(&self, path: &std::path::Path) -> std::io::Result<()> {
        self.deleted.lock().unwrap().push(path.to_path_buf());
        if path.is_dir() {
            std::fs::remove_dir_all(path)
        } else {
            std::fs::remove_file(path)
        }
    }
}

pub(super) fn draw(window: &mut VisualTestContext) {
    draw_frame(window);
    window.run_until_parked();
}

pub(super) fn wait_until(
    root: &Entity<AppRoot>,
    window: &mut VisualTestContext,
    cx: &TestAppContext,
    label: &str,
    mut predicate: impl FnMut(&AppRoot) -> bool,
) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        park_both(window, cx);
        if root.read_with(cx, |root, _| predicate(root)) {
            return;
        }
        assert!(std::time::Instant::now() < deadline, "等待超时: {label}");
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

pub(super) fn open_agent_files_root(
    cx: &mut TestAppContext,
    custom_roots: Vec<AgentRoot>,
) -> (Entity<AppRoot>, VisualTestContext) {
    let (root, window, _) = open_root(cx);
    root.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(Vec::new());
        root.replace_custom_agent_roots_for_test(custom_roots);
    });
    (root, window)
}

pub(super) fn open_agent_files_root_view(
    cx: &mut TestAppContext,
    custom_roots: Vec<AgentRoot>,
) -> (
    Entity<AppRoot>,
    VisualTestContext,
    Entity<super::super::side_view::SideView>,
) {
    let (root, mut window) = open_agent_files_root(cx, custom_roots);
    let view = open_agent_files_view(&root, &mut window, cx);
    wait_for_bounds(&mut window, "agent-files-root-0");
    (root, window, view)
}

pub(super) fn open_agent_files_view(
    root: &Entity<AppRoot>,
    window: &mut VisualTestContext,
    cx: &TestAppContext,
) -> Entity<super::super::side_view::SideView> {
    let _ = root_update(window, root, |root, window, cx| {
        root.activate_side_view(SideViewId::AgentFiles, window, cx)
    });
    draw(window);
    root.read_with(cx, |root, _| {
        root.side_views
            .instance(SideViewId::AgentFiles)
            .cloned()
            .expect("AgentFiles 必须已打开")
    })
}

pub(super) fn selector(text: String) -> &'static str {
    Box::leak(text.into_boxed_str())
}

/// 等待根内某行出现并返回其可见行索引；目录读取是异步后台任务。
pub(super) fn wait_for_row(window: &mut VisualTestContext, root_index: usize, name: &str) -> usize {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        draw(window);
        for index in 0..64 {
            let selector = selector(format!("agent-files-row-{root_index}-{index}-{name}"));
            if window.debug_bounds(selector).is_some() {
                return index;
            }
        }
        assert!(std::time::Instant::now() < deadline, "等待树行超时: {name}");
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

/// 等待调试元素出现；用于异步预检后才渲染的冲突面。
pub(super) fn wait_for_bounds(window: &mut VisualTestContext, selector: &'static str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        draw(window);
        if window.debug_bounds(selector).is_some() {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "等待元素超时: {selector}"
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

pub(super) fn click(window: &mut VisualTestContext, selector: &'static str) {
    let bounds = window
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("缺少可点击元素: {selector}"));
    window.simulate_click(bounds.center(), Modifiers::default());
    draw(window);
}

pub(super) fn right_click(window: &mut VisualTestContext, selector: &'static str) {
    let bounds = window
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("缺少右键目标: {selector}"));
    window.simulate_mouse_down(bounds.center(), MouseButton::Right, Modifiers::default());
    window.simulate_mouse_up(bounds.center(), MouseButton::Right, Modifiers::default());
    draw(window);
}

pub(super) fn saved_configs() -> (
    Arc<Mutex<Vec<AgentFilesConfig>>>,
    settings_agents::AgentFilesConfigSaveHook,
) {
    let saved = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&saved);
    let hook: settings_agents::AgentFilesConfigSaveHook =
        Arc::new(move |config: &AgentFilesConfig| {
            captured.lock().unwrap().push(config.clone());
            Ok(())
        });
    (saved, hook)
}

pub(super) fn ctrl_click(window: &mut VisualTestContext, selector: &'static str) {
    let bounds = window
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("缺少 Ctrl 点击目标: {selector}"));
    ctrl_click_at(window, bounds.center());
    draw(window);
}
