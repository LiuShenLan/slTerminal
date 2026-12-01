//! Agent 历史行展示：logo、相对路径第二行、tooltip 与 typed 兜底标题。

use super::*;
use crate::app_shell::app_root::agent_history::{
    AgentHistoryEntry, AgentHistoryRow, HistoryEntryGroup, row_detail, row_logo_path, row_title,
    row_tooltip,
};
use crate::i18n::UiLanguage;

fn history_row(id: &str, title: &str, cwd: Option<&str>) -> AgentHistoryRow {
    AgentHistoryRow {
        title: title.to_owned(),
        kind: crate::ai_agents::AgentKind::Claude,
        session_id: id.to_owned(),
        cwd: cwd.map(|cwd| CanonicalPath::new(cwd).unwrap()),
        group_root: None,
        resume: None,
        modified: std::time::SystemTime::UNIX_EPOCH,
        source_path: std::path::PathBuf::from("C:/sessions/row.jsonl"),
    }
}

fn project_entry(row: AgentHistoryRow, name: &str, root: &str) -> AgentHistoryEntry {
    AgentHistoryEntry {
        row,
        group: HistoryEntryGroup::Project {
            id: project_id(PROJECT_A),
            name: name.to_owned(),
            root: CanonicalPath::new(root).unwrap(),
        },
    }
}

fn path_entry(row: AgentHistoryRow, label: &str, root: &str) -> AgentHistoryEntry {
    AgentHistoryEntry {
        row,
        group: HistoryEntryGroup::Path {
            key: slterm_path::lexical_key(std::path::Path::new(root)),
            label: label.to_owned(),
            root: CanonicalPath::new(root).unwrap(),
        },
    }
}

fn unknown_entry(row: AgentHistoryRow) -> AgentHistoryEntry {
    AgentHistoryEntry {
        row,
        group: HistoryEntryGroup::Unknown,
    }
}

/// 第二行显示 cwd 相对分组根的路径，而不是 CLI 或分组名。
#[test]
fn history_row_detail_is_relative_to_the_group_root() {
    let sep = std::path::MAIN_SEPARATOR;
    let entry = project_entry(
        history_row("s1", "标题", Some("C:/Work/App/src/net")),
        "App",
        "C:/Work/App",
    );
    assert_eq!(
        row_detail(&entry, UiLanguage::EnUs),
        format!("src{sep}net"),
        "项目分组必须显示相对项目根的路径"
    );

    let entry = path_entry(
        history_row("s2", "标题", Some("C:/repo/crates/core")),
        "repo",
        "C:/repo",
    );
    assert_eq!(
        row_detail(&entry, UiLanguage::EnUs),
        format!("crates{sep}core"),
        "路径分组必须显示相对仓库根的路径"
    );
    assert!(
        !row_detail(&entry, UiLanguage::EnUs).contains("Claude"),
        "第二行不得重复 CLI 名"
    );
}

/// cwd 等于分组根时不重复分组名，回退为「根目录」或根目录名。
#[test]
fn history_row_detail_avoids_repeating_the_group_name() {
    let entry = project_entry(
        history_row("s1", "标题", Some("C:/Work/App")),
        "App",
        "C:/Work/App",
    );
    assert_eq!(
        row_detail(&entry, UiLanguage::EnUs),
        "Root directory",
        "根名与分组名相同时不得重复分组名"
    );

    let entry = project_entry(
        history_row("s2", "标题", Some("C:/Work/App")),
        "Renamed",
        "C:/Work/App",
    );
    assert_eq!(
        row_detail(&entry, UiLanguage::EnUs),
        "App",
        "分组名与根名不同时显示根目录名"
    );

    let unknown = unknown_entry(history_row("s3", "标题", None));
    assert_eq!(
        row_detail(&unknown, UiLanguage::EnUs),
        "Unknown location",
        "无 cwd 的行必须显示路径未知"
    );
}

/// tooltip 包含完整标题、CLI、完整 cwd、会话 ID 与恢复可用性。
#[test]
fn history_row_tooltip_contains_identity_and_resume_state() {
    let mut row = history_row(
        "0199a213-c2a4-7cf5-8f6b-d746fbb6e86c",
        "修复登录",
        Some("C:/Work/App"),
    );
    row.resume = Some("claude --resume 0199a213".to_owned());
    let entry = project_entry(row, "App", "C:/Work/App");
    let tooltip = row_tooltip(&entry, UiLanguage::EnUs);
    for expected in [
        "修复登录",
        "Claude",
        "C:/Work/App",
        "0199a213-c2a4-7cf5-8f6b-d746fbb6e86c",
        "Resume command available",
    ] {
        assert!(
            tooltip.contains(expected),
            "tooltip 缺少 {expected}: {tooltip}"
        );
    }

    let entry = project_entry(
        history_row("no-resume", "无恢复", Some("C:/Work/App")),
        "App",
        "C:/Work/App",
    );
    let tooltip = row_tooltip(&entry, UiLanguage::EnUs);
    assert!(tooltip.contains("Resume command unavailable"));
    assert!(!tooltip.contains("Resume command available"));
}

/// 空标题使用 typed 兜底标题；英文界面不得出现中文。
#[test]
fn history_row_title_uses_typed_fallback() {
    let row = history_row("0199a213-c2a4-7cf5-8f6b-d746fbb6e86c", "", None);
    assert_eq!(
        row_title(&row, UiLanguage::EnUs),
        "Claude Code session 0199a213"
    );
    assert!(
        !row_title(&row, UiLanguage::EnUs).contains('会'),
        "英文兜底标题不得含中文"
    );
    assert_eq!(
        row_title(&row, UiLanguage::ZhCn),
        "Claude Code 会话 0199a213"
    );
    assert_eq!(
        row_title(&history_row("s", "原文标题", None), UiLanguage::EnUs),
        "原文标题",
        "有标题时不得改写"
    );
}

/// 行渲染必须使用品牌 logo 资产；logo 资产按 AgentKind 单点映射。
#[test]
fn history_row_logo_uses_the_brand_asset() {
    let row = history_row("s", "标题", None);
    assert_eq!(row_logo_path(&row), Some("icons/cli/claude.svg"));
}

/// 真实渲染记录每行的 logo 资产与相对路径第二行。
#[gpui::test]
fn history_rows_render_brand_logo_and_group_relative_detail(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let claude = home.join(".claude").join("projects").join("D--project");
    std::fs::create_dir_all(&claude).unwrap();
    let repo = temp.path().join("LogoRepo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    let cwd = repo.join("nested");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::write(
        claude.join("logo.jsonl"),
        serde_json::json!({
            "type": "summary",
            "summary": "Logo 行",
            "cwd": cwd.to_str().unwrap(),
        })
        .to_string()
            + "\n",
    )
    .unwrap();

    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| root.set_session_home_for_test(home.clone()));
    let view = open_agent_history(&root, &mut window, cx);
    for _ in 0..8 {
        window.run_until_parked();
        cx.run_until_parked();
    }
    draw_frame(&mut window);

    let logos = view.read_with(cx, |view, _| view.agent_history_rendered_logos_for_test());
    assert!(
        logos.contains(&Some("icons/cli/claude.svg")),
        "历史行必须渲染 Claude 品牌 logo: {logos:?}"
    );
    let details = view.read_with(cx, |view, _| {
        view.agent_history_detail_labels_for_test(UiLanguage::EnUs)
    });
    assert_eq!(
        details,
        vec!["nested".to_owned()],
        "第二行必须是相对分组根的路径"
    );
    let index = root.read_with(cx, |root, _| {
        root.agent_history
            .iter()
            .position(|row| row.title == "Logo 行")
            .expect("扫描必须发现历史会话")
    });
    let detail_selector: &'static str =
        Box::leak(format!("agent-history-detail-{index}").into_boxed_str());
    assert!(
        window.debug_bounds(detail_selector).is_some(),
        "第二行必须真实渲染"
    );
}
