//! 设置页 AgentRoot 管理：列表、改名、能力开关、删除与新增的重复拒绝。

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::Modifiers;
use slterm_settings::AgentRoot;

use super::*;
use crate::platform::windows_integration::FakeWindowsIntegration;

fn root_id(seed: u64) -> slterm_settings::AgentRootId {
    let mut bytes = *uuid::Uuid::now_v7().as_bytes();
    bytes[15] ^= seed as u8;
    slterm_settings::AgentRootId::from_bytes(bytes).unwrap()
}

fn custom_root(seed: u64, name: &str, path: &std::path::Path) -> AgentRoot {
    AgentRoot::custom(
        root_id(seed),
        name.to_owned(),
        path.to_string_lossy().into_owned(),
    )
    .unwrap()
}

pub(super) fn open_agent_roots(root: &Entity<AppRoot>, window: &mut VisualTestContext) {
    super::settings_pages::focus_workspace(root, window);
    super::settings_pages::open_settings(window);
    draw_frame(window);
    let page = window.debug_bounds("settings-page-agent-basic").unwrap();
    window.simulate_click(page.center(), Modifiers::default());
    draw_frame(window);
    let open = window.debug_bounds("settings-open-agent-roots").unwrap();
    window.simulate_click(open.center(), Modifiers::default());
    draw_frame(window);
}

fn wait_until(
    root: &Entity<AppRoot>,
    window: &mut VisualTestContext,
    cx: &TestAppContext,
    predicate: impl FnMut(&AppRoot) -> bool,
) {
    super::agent_files_support::wait_until(root, window, cx, "AgentRoot 状态", predicate);
}

fn click_selector(window: &mut VisualTestContext, selector: &'static str) {
    let bounds = window.debug_bounds(selector).unwrap();
    window.simulate_click(bounds.center(), Modifiers::default());
    draw_frame(window);
}

/// 新增根经目录选择与真实查重；重复目录拒绝且不写盘。
#[gpui::test]
fn agent_roots_dialog_adds_root_and_rejects_duplicate(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let first = temp.path().join("first");
    let second = temp.path().join("second");
    for directory in [&first, &second] {
        std::fs::create_dir(directory).unwrap();
    }
    let windows = Arc::new(FakeWindowsIntegration::default());
    let (root_entity, mut window) =
        super::open_root_with_windows(cx, AppRootPersistence::empty(None), windows.clone());
    let saved = Arc::new(Mutex::new(Vec::<Vec<AgentRoot>>::new()));
    let captured = Arc::clone(&saved);
    root_entity.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(Vec::new());
        root.replace_custom_agent_roots_for_test(vec![custom_root(1, "Existing", &first)]);
        root.set_agent_roots_save_for_test(Arc::new(move |roots| {
            captured.lock().unwrap().push(roots.to_vec());
            Ok(())
        }));
    });
    open_agent_roots(&root_entity, &mut window);

    windows.set_folder_target(Some(second));
    let add = window.debug_bounds("agent-root-add").unwrap();
    window.simulate_click(add.center(), Modifiers::default());
    wait_until(&root_entity, &mut window, cx, |root| {
        root.custom_agent_roots.len() == 2
    });
    assert_eq!(saved.lock().unwrap().last().unwrap().len(), 2);

    windows.set_folder_target(Some(first));
    let add = window.debug_bounds("agent-root-add").unwrap();
    window.simulate_click(add.center(), Modifiers::default());
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        park_both(&mut window, cx);
        if window.debug_bounds("agent-roots-error").is_some() {
            break;
        }
        assert!(Instant::now() < deadline, "等待重复目录提示超时");
        std::thread::sleep(Duration::from_millis(25));
    }
    assert_eq!(
        root_entity.read_with(cx, |root, _| root.custom_agent_roots.len()),
        2,
        "重复目录不得新增根"
    );
    assert_eq!(saved.lock().unwrap().len(), 1, "重复候选不得写盘");
}

/// 根设置读取失败与未解析条目在设置页显示专用错误。
#[gpui::test]
fn agent_roots_dialog_surfaces_load_error_and_unresolved_items(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let path = temp_project_dir(&temp, "unresolved-root");
    let (root, mut window, _) = open_root(cx);
    open_agent_roots(&root, &mut window);
    let bad = AgentRoot::custom(
        root_id(7),
        "Broken".to_owned(),
        path.to_string_lossy().into_owned(),
    )
    .unwrap();
    root.update(cx, |root, cx| {
        root.agent_roots_error = Some(crate::agent_root_service::AgentRootLoadError::Invalid);
        root.unresolved_agent_roots = vec![slterm_settings::UnresolvedAgentRoot::from_root(
            &bad,
            slterm_settings::AgentRootError::InvalidPath,
        )];
        cx.notify();
    });
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("agent-roots-load-error").is_some(),
        "根设置读取失败必须显示专用错误"
    );
    assert!(
        window.debug_bounds("agent-roots-unresolved-0").is_some(),
        "未解析自定义根必须进入设置页错误区"
    );
}

/// 持久缺失根不阻断其他根编辑；编辑后缺失根与原始未解析条目都保留。
#[gpui::test]
fn agent_roots_edit_tolerates_persisted_missing_and_unresolved_roots(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let present = temp.path().join("present");
    let missing = temp.path().join("missing");
    std::fs::create_dir(&present).unwrap();
    let (root_entity, mut window, _) = open_root(cx);
    let alpha = custom_root(1, "Alpha", &present);
    let beta = custom_root(2, "BetaMissing", &missing);
    let alpha_id = alpha.id();
    let (_, decoded_bad) = {
        use slterm_settings::json::Value;
        let segment = Value::Object(vec![(
            "roots".to_owned(),
            Value::Array(vec![Value::Object(vec![
                ("id".to_owned(), Value::String("not-an-id".to_owned())),
                ("name".to_owned(), Value::String("BrokenRaw".to_owned())),
            ])]),
        )]);
        let decoded = slterm_settings::agent_roots_from_segment_lenient(Some(&segment)).unwrap();
        (decoded.roots, decoded.unresolved)
    };
    let saved = Arc::new(Mutex::new(Vec::<Vec<AgentRoot>>::new()));
    let captured = Arc::clone(&saved);
    root_entity.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(Vec::new());
        root.replace_custom_agent_roots_for_test(vec![alpha, beta.clone()]);
        root.unresolved_agent_roots.extend(decoded_bad);
        root.set_agent_roots_save_for_test(Arc::new(move |roots| {
            captured.lock().unwrap().push(roots.to_vec());
            Ok(())
        }));
    });
    open_agent_roots(&root_entity, &mut window);

    click_selector(&mut window, "agent-root-write-0");
    wait_until(&root_entity, &mut window, cx, |root| {
        root.custom_agent_roots
            .first()
            .is_some_and(|root| root.id() == alpha_id && root.capabilities().write)
    });
    let last = saved.lock().unwrap().last().cloned().expect("必须保存候选");
    assert_eq!(last.len(), 2, "缺失根必须随候选保留: {last:?}");
    assert!(
        last.iter()
            .any(|root| root.id() == beta.id() && root.path() == beta.path())
    );
    root_entity.read_with(cx, |root, _| {
        assert!(root.agent_roots_error.is_none());
        assert!(
            root.unresolved_agent_roots
                .iter()
                .any(|entry| entry.has_raw_entry() && entry.display_name() == Some("BrokenRaw")),
            "编辑无关根不得丢弃未解析原始条目"
        );
        assert!(
            root.agent_roots_base
                .missing
                .iter()
                .any(|view| view.display_name == "BetaMissing"),
            "缺失根必须继续显示在未发现组"
        );
    });
    draw_frame(&mut window);
    assert!(window.debug_bounds("agent-roots-error").is_none());
}

/// 忙时禁用控件并拒绝关闭；重开对话框获得新实例代次。
#[gpui::test]
fn agent_roots_busy_dialog_rejects_close_and_new_generation_reopens(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let custom = temp_project_dir(&temp, "custom");
    let (root_entity, mut window, _) = open_root(cx);
    root_entity.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(Vec::new());
        root.replace_custom_agent_roots_for_test(vec![custom_root(1, "BusyRoot", &custom)]);
    });
    open_agent_roots(&root_entity, &mut window);
    let first_generation = root_entity
        .read_with(cx, |root, _| root.agent_roots_dialog_generation_for_test())
        .expect("对话框必须已打开");
    root_entity.update(cx, |root, _| {
        root.set_agent_roots_dialog_busy_for_test(true)
    });
    draw_frame(&mut window);
    assert!(window.debug_bounds("agent-roots-busy").is_some());

    click_selector(&mut window, "agent-root-write-0");
    root_entity.read_with(cx, |root, _| {
        assert!(
            !root.custom_agent_roots[0].capabilities().write,
            "忙态开关不得触发变更"
        );
    });
    click_selector(&mut window, "agent-roots-close");
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("agent-roots-dialog").is_some(),
        "忙态关闭必须被拒绝并保留对话框"
    );
    window.simulate_keystrokes("escape");
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("agent-roots-dialog").is_some(),
        "忙态 Escape 必须被拒绝"
    );

    root_entity.update(cx, |root, _| {
        root.set_agent_roots_dialog_busy_for_test(false)
    });
    draw_frame(&mut window);
    click_selector(&mut window, "agent-roots-close");
    draw_frame(&mut window);
    assert!(window.debug_bounds("agent-roots-dialog").is_none());
    open_agent_roots(&root_entity, &mut window);
    let second_generation = root_entity
        .read_with(cx, |root, _| root.agent_roots_dialog_generation_for_test())
        .expect("重开对话框必须存在");
    assert_ne!(first_generation, second_generation);
}
