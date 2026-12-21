//! 加密备份测试共用夹具：固定归档、口令、临时根与 junction 注入。

use std::fs;
use std::path::Path;

use slterm_path::AppPaths;

use super::{
    ARCHIVE_VERSION, BackupArchive, BackupCategory, BackupEntry, BackupManifest, BackupSelection,
};

pub(crate) const PASSPHRASE: &str = "correct horse";
pub(crate) const SHORT_PASSPHRASE: &str = "short";

pub(crate) fn split_paths(root: &Path) -> AppPaths {
    AppPaths::new(root.join("config"), root.join("local")).unwrap()
}

pub(crate) fn split_fixture(root: &Path) -> AppPaths {
    let paths = split_paths(root);
    fs::create_dir_all(paths.config_root()).unwrap();
    fs::create_dir_all(paths.local_root()).unwrap();
    paths
}

pub(crate) fn archive() -> BackupArchive {
    BackupArchive {
        manifest: BackupManifest {
            version: ARCHIVE_VERSION,
            categories: vec![BackupCategory::Settings],
        },
        entries: vec![BackupEntry {
            category: BackupCategory::Settings,
            name: "settings.json".into(),
            bytes: br#"{"appearance":{"theme":"Nord"}}"#.to_vec().into(),
        }],
    }
}

pub(crate) fn selection() -> BackupSelection {
    BackupSelection::from_categories([BackupCategory::Settings])
}

pub(crate) fn assert_current_user_only(path: &Path) {
    let dacl = crate::atomic_file::dacl_sddl(path).expect("读取 DACL");
    let (control, aces) = dacl.split_once('(').expect("SDDL 必须包含 ACE");
    assert!(matches!(control, "D:P" | "D:PAI"), "必须禁止继承: {dacl}");
    assert!(
        aces.starts_with("A;") && !aces.contains(")("),
        "唯一显式 ACE: {dacl}"
    );
}

pub(crate) fn create_junction(link: &Path, target: &Path) {
    let status = std::process::Command::new("cmd")
        .args([
            "/C",
            "mklink",
            "/J",
            link.to_str().unwrap(),
            target.to_str().unwrap(),
        ])
        .status()
        .unwrap();
    assert!(status.success(), "Windows 必须能创建临时目录 junction");
}
