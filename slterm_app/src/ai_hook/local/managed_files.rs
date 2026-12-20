//! 归属指纹:内容全等 + `.slterm-managed` marker(SHA-256)双通道判归属
//! (上游第三通道 legacy hash 白名单随双名兼容层整支裁剪——slTerminal 无
//! 历史安装)。安装/检视/卸载共用同一判断;被用户编辑过的同名文件报
//! Conflict 保留不动,设置页据此不把同名用户文件显示成已接入。

use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};

use sha2::{Digest as _, Sha256};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Install {
    Installed,
    Current,
    Conflict,
}

pub(super) fn fingerprint(content: &[u8]) -> String {
    let mut fingerprint = String::with_capacity(64);
    for byte in Sha256::digest(content).iter() {
        let _ = write!(&mut fingerprint, "{byte:02x}");
    }
    fingerprint
}

/// 硬只读保护：slterm 归属 marker、statusLine 接管材料与任一既有 sidecar
/// marker 的宿主文件。打开、保存与 CRUD/粘贴共用；不依赖子树授权排除。
pub(crate) fn is_protected_path(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    if name.ends_with(".slterm-managed")
        || name == "hooks.slterm-managed.json"
        || name == super::statusline::STATUSLINE_SCRIPT
        || name == super::statusline::STATUSLINE_MARKER
    {
        return true;
    }
    marker_path(path).exists()
}

fn marker_path(path: &Path) -> PathBuf {
    path.with_extension(format!(
        "{}.slterm-managed",
        path.extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
    ))
}

fn read_if_present(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(content) => Ok(Some(content)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn is_owned(path: &Path, content: &[u8], expected: &[u8]) -> bool {
    let actual = fingerprint(content);
    if content == expected
        || std::fs::read_to_string(marker_path(path)).is_ok_and(|marker| marker.trim() == actual)
    {
        return true;
    }
    // 磁盘文件与内嵌模板不一致(被编辑/被替换)→ 审计留痕。
    // 只落期望/实测 SHA-256 指纹,不落文件内容。
    crate::audit::hook_hash_mismatch(path, &fingerprint(expected), &actual);
    false
}

/// 复用安装/卸载的归属判断;设置页不能把同名的用户文件显示成已接入。
pub(super) fn installed(path: &Path, content: &str) -> io::Result<bool> {
    match read_if_present(path)? {
        Some(bytes) => {
            if !is_owned(path, &bytes, content.as_bytes()) {
                return Err(io::Error::other(format!(
                    "Preserving edited or unmanaged integration: {}",
                    path.display()
                )));
            }
            Ok(true)
        }
        None => Ok(false),
    }
}

/// 幂等安装:内容全等 + marker 在手 → Current;归属判不明 → Conflict
/// (不覆盖)。marker 只在内容原子写完后落下——崩溃不会把半个文件误认成
/// 我们所有,后续也绝不凭文件名覆盖用户同名文件。
pub(super) fn install(path: &Path, content: &str) -> io::Result<Install> {
    let _lock = crate::atomic_file::try_lock(path)?
        .ok_or_else(|| io::Error::other("Hook configuration is busy"))?;
    let current = read_if_present(path)?;
    if current
        .as_ref()
        .is_some_and(|bytes| !is_owned(path, bytes, content.as_bytes()))
    {
        return Ok(Install::Conflict);
    }
    let expected = fingerprint(content.as_bytes());
    let marker = marker_path(path);
    if current.as_deref() == Some(content.as_bytes())
        && std::fs::read_to_string(&marker).is_ok_and(|value| value.trim() == expected)
    {
        return Ok(Install::Current);
    }
    crate::audit::write_cli_config(path, content.as_bytes(), "ai_hook::local::managed_files")?;
    crate::audit::write_cli_config(
        &marker,
        format!("{expected}\n").as_bytes(),
        "ai_hook::local::managed_files::marker",
    )?;
    Ok(Install::Installed)
}

pub(super) fn remove(path: &Path, content: &str) -> io::Result<bool> {
    if path.parent().is_some_and(|parent| !parent.is_dir()) {
        return Ok(false);
    }
    let _lock = crate::atomic_file::try_lock(path)?
        .ok_or_else(|| io::Error::other("Hook configuration is busy"))?;
    let marker = marker_path(path);
    let Some(bytes) = read_if_present(path)? else {
        // 宿主已被外部删除仍须清理归属 marker，避免后续同名用户文件误受保护。
        if marker.is_file() {
            std::fs::remove_file(&marker)?;
        }
        return Ok(false);
    };
    if !is_owned(path, &bytes, content.as_bytes()) {
        return Err(io::Error::other(format!(
            "Preserving edited or unmanaged integration: {}",
            path.display()
        )));
    }
    std::fs::remove_file(path)?;
    if marker.is_file() {
        std::fs::remove_file(&marker)?;
    }
    Ok(true)
}

#[cfg(test)]
mod managed_files_tests {
    use super::{Install, install, installed, is_protected_path, remove};

    #[test]
    fn managed_file_install_is_idempotent_and_marks_ownership() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("slterm.js");

        assert_eq!(install(&path, "bridge v1").unwrap(), Install::Installed);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "bridge v1");
        assert!(installed(&path, "bridge v1").unwrap());
        assert_eq!(install(&path, "bridge v1").unwrap(), Install::Current);
        // marker 通道:内容被改写回全等之前,marker 也认归属。
        assert!(remove(&path, "bridge v1").unwrap());
        assert!(!path.exists());
        assert!(!directory.path().join("slterm.js.slterm-managed").exists());
    }

    #[test]
    fn edited_files_report_conflict_and_survive_update_and_remove() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("slterm.js");
        install(&path, "version one").unwrap();
        std::fs::write(&path, "version one with user changes").unwrap();

        assert_eq!(install(&path, "version two").unwrap(), Install::Conflict);
        assert!(remove(&path, "version two").is_err());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "version one with user changes"
        );
    }

    #[test]
    fn protected_paths_cover_markers_statusline_and_sidecars() {
        let directory = tempfile::tempdir().unwrap();
        let plain = directory.path().join("notes.txt");
        std::fs::write(&plain, "user").unwrap();
        assert!(!is_protected_path(&plain));
        assert!(is_protected_path(
            &directory.path().join("x.slterm-managed")
        ));
        assert!(is_protected_path(
            &directory.path().join("hooks.slterm-managed.json")
        ));
        assert!(is_protected_path(
            &directory
                .path()
                .join(super::super::statusline::STATUSLINE_SCRIPT)
        ));
        assert!(is_protected_path(
            &directory
                .path()
                .join(super::super::statusline::STATUSLINE_MARKER)
        ));
        let plugin = directory.path().join("slterm.js");
        std::fs::write(&plugin, "managed").unwrap();
        std::fs::write(plugin.with_file_name("slterm.js.slterm-managed"), "hash").unwrap();
        assert!(is_protected_path(&plugin));
    }

    #[test]
    fn unmanaged_same_name_files_are_neither_claimed_nor_shown_as_installed() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("slterm.ts");
        std::fs::write(&path, "user extension").unwrap();

        // 设置页视角:同名用户文件报 Conflict(Err),不误显示为已接入。
        assert!(installed(&path, "our extension").is_err());
        assert_eq!(install(&path, "our extension").unwrap(), Install::Conflict);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "user extension");
        assert!(!path.with_extension("ts.slterm-managed").exists());
    }
}

#[cfg(test)]
mod invariant_tests {
    use super::*;

    #[test]
    fn missing_host_removal_clears_orphan_marker() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("slterm.js");
        assert_eq!(install(&path, "bridge").unwrap(), Install::Installed);
        std::fs::remove_file(&path).unwrap();
        assert!(marker_path(&path).is_file());
        assert!(is_protected_path(&path));
        assert!(!remove(&path, "bridge").unwrap());
        assert!(!marker_path(&path).exists(), "宿主缺失也必须清理 marker");
        std::fs::write(&path, "user file").unwrap();
        assert!(!is_protected_path(&path), "未来同名用户文件不得误受保护");
    }

    #[test]
    fn install_and_remove_are_serialized_by_path_lock() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("slterm.js");
        let held = crate::atomic_file::try_lock(&path).unwrap().unwrap();
        assert!(install(&path, "bridge").is_err(), "持锁期间安装必须失败");
        assert!(!path.exists());
        assert!(remove(&path, "bridge").is_err(), "持锁期间卸载必须失败");
        drop(held);
        assert_eq!(install(&path, "bridge").unwrap(), Install::Installed);
        assert!(remove(&path, "bridge").unwrap());
    }
}
