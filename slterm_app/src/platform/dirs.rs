//! 应用数据根的平台解析与启动缓存。
//!
//! `AppPaths` 是纯值对象；本模块只在启动入口读取双根覆盖变量，缺省经
//! Windows Known Folder API 将配置与本地状态统一解析到
//! `%LOCALAPPDATA%\slterm\config` 与 `%LOCALAPPDATA%\slterm\data`。
//! 生产调用点只读启动缓存，不重复读取环境。

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use sha2::{Digest as _, Sha256};
use slterm_path::{AppPaths, AppPathsError};

/// 用户主目录。Windows 优先 `USERPROFILE`,回退 `HOME`;空串视为
/// 未设置(登录管理器实踩过)。
pub fn home_dir() -> Option<PathBuf> {
    home_dir_from(|name| std::env::var_os(name))
}

fn home_dir_from(lookup: impl Fn(&str) -> Option<std::ffi::OsString>) -> Option<PathBuf> {
    for variable in ["USERPROFILE", "HOME"] {
        if let Some(value) = lookup(variable) {
            let path = PathBuf::from(value);
            if !path.as_os_str().is_empty() {
                return Some(path);
            }
        }
    }
    None
}

/// 启动数据根解析结果；覆盖事实供调试演练校验复用。
#[derive(Debug)]
struct ResolvedAppPaths {
    paths: AppPaths,
    #[cfg(any(test, feature = "update-test-source"))]
    config_overridden: bool,
    #[cfg(any(test, feature = "update-test-source"))]
    local_overridden: bool,
}

#[cfg(any(test, feature = "update-test-source"))]
impl ResolvedAppPaths {
    fn data_roots_are_overridden(&self) -> bool {
        self.config_overridden && self.local_overridden
    }
}

/// 数据根解析失败；不静默回退到另一目录。
#[derive(Debug)]
pub(crate) enum PathResolutionError {
    Invalid(AppPathsError),
    LocalAppData { message: String },
    CreateDirectory { path: PathBuf, message: String },
}

impl std::fmt::Display for PathResolutionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(error) => std::fmt::Display::fmt(error, formatter),
            Self::LocalAppData { message } => {
                write!(
                    formatter,
                    "无法解析 Windows 数据目录 %LOCALAPPDATA%：{message}"
                )
            }
            Self::CreateDirectory { path, message } => {
                write!(formatter, "无法创建数据目录 {}：{message}", path.display())
            }
        }
    }
}

impl std::error::Error for PathResolutionError {}

fn resolve_from(
    mut variable: impl FnMut(&str) -> Option<OsString>,
    mut local_app_data: impl FnMut() -> Result<PathBuf, PathResolutionError>,
) -> Result<ResolvedAppPaths, PathResolutionError> {
    let config_override = variable("SLTERM_CONFIG_DIR").map(PathBuf::from);
    #[cfg(any(test, feature = "update-test-source"))]
    let config_overridden = config_override.is_some();
    let local_override = variable("SLTERM_LOCAL_DIR").map(PathBuf::from);
    #[cfg(any(test, feature = "update-test-source"))]
    let local_overridden = local_override.is_some();
    let config_root = match config_override {
        Some(path) => path,
        None => local_app_data()?.join("slterm").join("config"),
    };
    let local_root = match local_override {
        Some(path) => path,
        None => local_app_data()?.join("slterm").join("data"),
    };
    Ok(ResolvedAppPaths {
        paths: AppPaths::new(config_root, local_root).map_err(PathResolutionError::Invalid)?,
        #[cfg(any(test, feature = "update-test-source"))]
        config_overridden,
        #[cfg(any(test, feature = "update-test-source"))]
        local_overridden,
    })
}

fn create_roots(paths: &AppPaths) -> Result<(), PathResolutionError> {
    for root in [paths.config_root(), paths.local_root()] {
        std::fs::create_dir_all(root).map_err(|error| PathResolutionError::CreateDirectory {
            path: root.to_path_buf(),
            message: error.to_string(),
        })?;
    }
    Ok(())
}

static RESOLVED_PATHS: OnceLock<ResolvedAppPaths> = OnceLock::new();

/// 启动入口唯一的环境读取与目录创建点；失败不降级到其他数据根。
pub(crate) fn initialize() -> Result<&'static AppPaths, PathResolutionError> {
    if let Some(resolved) = RESOLVED_PATHS.get() {
        return Ok(&resolved.paths);
    }
    let resolved = resolve_from(|name| std::env::var_os(name), known_local_app_data)?;
    create_roots(&resolved.paths)?;
    let _ = RESOLVED_PATHS.set(resolved);
    Ok(&RESOLVED_PATHS
        .get()
        .expect("AppPaths 初始化后必须存在")
        .paths)
}

#[cfg(not(test))]
fn resolution() -> &'static ResolvedAppPaths {
    RESOLVED_PATHS.get().expect("启动入口必须先初始化 AppPaths")
}

/// 测试进程共享隔离双根；不读取真实环境或用户目录。
#[cfg(test)]
fn resolution() -> &'static ResolvedAppPaths {
    RESOLVED_PATHS.get_or_init(|| {
        let root = std::env::temp_dir().join(format!("slterm-test-data-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = AppPaths::new(root.join("config"), root.join("data")).unwrap();
        create_roots(&paths).unwrap();
        ResolvedAppPaths {
            paths,
            config_overridden: true,
            local_overridden: true,
        }
    })
}

pub(crate) fn app_paths() -> &'static AppPaths {
    &resolution().paths
}

pub(crate) fn config_dir() -> &'static Path {
    app_paths().config_root()
}

pub(crate) fn local_dir() -> &'static Path {
    app_paths().local_root()
}

/// Windows 路径身份的无损 SHA-256：逐 UTF-16 码单元编码，拒绝有损 UTF-8 碰撞。
pub(crate) fn stable_path_hash(path: &Path) -> [u8; 32] {
    use std::os::windows::ffi::OsStrExt;

    let mut hasher = Sha256::new();
    for unit in path.as_os_str().encode_wide() {
        hasher.update(unit.to_le_bytes());
    }
    hasher.finalize().into()
}

#[cfg(any(test, feature = "update-test-source"))]
pub(crate) fn data_roots_are_overridden() -> bool {
    resolution().data_roots_are_overridden()
}

/// 解析 Windows Known Folder 路径（UTF-16 无损）；释放 COM 任务内存。
pub(super) fn known_folder_path(id: &windows::core::GUID) -> Result<PathBuf, windows::core::Error> {
    use std::os::windows::ffi::OsStringExt;

    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{KF_FLAG_DEFAULT, SHGetKnownFolderPath};

    // SAFETY: 在释放 COM 分配前复制完整 UTF-16 路径。
    unsafe {
        let path = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None)?;
        let directory = OsString::from_wide(path.as_wide());
        CoTaskMemFree(Some(path.0.cast()));
        Ok(PathBuf::from(directory))
    }
}

fn known_local_app_data() -> Result<PathBuf, PathResolutionError> {
    use windows::Win32::UI::Shell::FOLDERID_LocalAppData;

    known_folder_path(&FOLDERID_LocalAppData).map_err(|error| PathResolutionError::LocalAppData {
        message: error.to_string(),
    })
}

#[cfg(test)]
mod dirs_tests {
    use super::*;

    #[test]
    fn home_dir_prefers_userprofile_and_ignores_empty_values() {
        // 注入检索函数,避免污染并发测试进程环境。
        let empty = |name: &str| (name == "USERPROFILE").then(|| OsString::from(""));
        assert_eq!(home_dir_from(empty), None);

        let both = |name: &str| match name {
            "USERPROFILE" => Some(OsString::from("C:/first")),
            "HOME" => Some(OsString::from("C:/home")),
            _ => None,
        };
        assert_eq!(home_dir_from(both), Some(PathBuf::from("C:/first")));

        let home_only = |name: &str| (name == "HOME").then(|| OsString::from("C:/home"));
        assert_eq!(home_dir_from(home_only), Some(PathBuf::from("C:/home")));
    }

    #[test]
    fn known_folder_path_resolves_an_existing_absolute_directory() {
        use windows::Win32::UI::Shell::FOLDERID_LocalAppData;

        let path = known_folder_path(&FOLDERID_LocalAppData).expect("Known Folder 必须可解析");
        assert!(path.is_absolute());
        assert!(path.is_dir());
    }
}

#[cfg(test)]
mod app_paths_resolution_tests {
    use super::*;

    fn default_local_app_data() -> Result<PathBuf, PathResolutionError> {
        Ok(PathBuf::from("C:/local"))
    }

    #[test]
    fn app_paths_resolve_rejects_relative_and_empty_overrides() {
        for (config, local, expect_config) in [
            (Some("relative/config"), None, true),
            (Some(""), None, true),
            (None, Some("relative/local"), false),
            (None, Some(""), false),
        ] {
            let result = resolve_from(
                |name| match name {
                    "SLTERM_CONFIG_DIR" => config.map(OsString::from),
                    "SLTERM_LOCAL_DIR" => local.map(OsString::from),
                    _ => None,
                },
                default_local_app_data,
            );
            if expect_config {
                assert!(matches!(
                    result,
                    Err(PathResolutionError::Invalid(
                        AppPathsError::ConfigRootNotAbsolute(_)
                    ))
                ));
            } else {
                assert!(matches!(
                    result,
                    Err(PathResolutionError::Invalid(
                        AppPathsError::LocalRootNotAbsolute(_)
                    ))
                ));
            }
        }
    }

    #[test]
    fn app_paths_resolve_preserves_non_unicode_overrides() {
        use std::os::windows::ffi::OsStringExt;

        let config = OsString::from_wide(&[b'C' as u16, b':' as u16, b'\\' as u16, 0xD800]);
        let local = OsString::from_wide(&[b'D' as u16, b':' as u16, b'\\' as u16, 0xD801]);
        let expected_config = PathBuf::from(&config);
        let expected_local = PathBuf::from(&local);
        let resolved = resolve_from(
            |name| match name {
                "SLTERM_CONFIG_DIR" => Some(config.clone()),
                "SLTERM_LOCAL_DIR" => Some(local.clone()),
                _ => None,
            },
            || panic!("覆盖路径不应触发 Known Folder"),
        )
        .unwrap();

        assert_eq!(resolved.paths.config_root(), expected_config);
        assert_eq!(resolved.paths.local_root(), expected_local);
    }
}
