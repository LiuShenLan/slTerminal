//! Windows 文件打开解析：规范位置与读取句柄身份来自同一真实目标。

use std::{io, path::PathBuf};

use slterm_path::{CanonicalPath, ResolvedPath};

pub(crate) trait DocumentPathResolver: Send + Sync {
    fn resolve(&self, lexical: &CanonicalPath) -> io::Result<ResolvedPath>;

    /// 解析既有条目本身，不跟随最终组件；删除、重命名与复制链接对象共用。
    ///
    /// 测试解析器可沿用 [`Self::resolve`]；生产实现必须保留词法入口身份。
    fn resolve_entry(&self, lexical: &CanonicalPath) -> io::Result<ResolvedPath> {
        self.resolve(lexical)
    }

    fn resolve_write_target(&self, lexical: &CanonicalPath) -> io::Result<ResolvedPath> {
        self.resolve(lexical)
    }
}

pub(crate) struct SystemDocumentPathResolver;

impl SystemDocumentPathResolver {
    fn open_identity(path: &std::path::Path, follow_final: bool) -> io::Result<ResolvedPath> {
        use std::os::windows::fs::OpenOptionsExt as _;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        };

        // 目录身份也必须来自真实句柄；普通 File::open 在 Windows 上拒绝目录。
        let mut flags = FILE_FLAG_BACKUP_SEMANTICS;
        if !follow_final {
            flags |= FILE_FLAG_OPEN_REPARSE_POINT;
        }
        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(flags)
            .open(path)?;
        let identity = crate::atomic_file::file_identity(&file)?;
        let canonical = CanonicalPath::new(path)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        Ok(ResolvedPath::new(canonical, Some(identity)))
    }
}

/// 词法路径中第一个链接条目的位置；不存在或遇到不存在的组件即停止。
///
/// 该位置用于把链接目标绑定到条目所在根的授权，不跟随到任何目标。
fn first_link_prefix(path: &std::path::Path) -> Option<CanonicalPath> {
    let mut prefix = PathBuf::new();
    for component in path.components() {
        prefix.push(component.as_os_str());
        if matches!(
            component,
            std::path::Component::Prefix(_) | std::path::Component::RootDir
        ) {
            continue;
        }
        match std::fs::symlink_metadata(&prefix) {
            Ok(metadata) => {
                // 只有名称代理类 reparse 点按链接授权；云占位等其余类型保持普通路径语义。
                if crate::platform::file_operations::is_reparse_point(&metadata)
                    && crate::platform::file_operations::is_name_surrogate_link(&prefix)
                {
                    return CanonicalPath::new(prefix).ok();
                }
            }
            Err(_) => return None,
        }
    }
    None
}

fn with_link_origin(mut resolved: ResolvedPath, lexical: &std::path::Path) -> ResolvedPath {
    if let Some(origin) = first_link_prefix(lexical) {
        resolved = resolved.with_link_origin(origin);
    }
    resolved
}

impl DocumentPathResolver for SystemDocumentPathResolver {
    fn resolve(&self, lexical: &CanonicalPath) -> io::Result<ResolvedPath> {
        let canonical = dunce::canonicalize(lexical.as_path())?;
        let resolved = Self::open_identity(&canonical, true)?;
        Ok(with_link_origin(
            resolved.with_lexical(lexical.clone()),
            lexical.as_path(),
        ))
    }

    fn resolve_entry(&self, lexical: &CanonicalPath) -> io::Result<ResolvedPath> {
        let parent = lexical
            .as_path()
            .parent()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "条目缺少父目录"))?;
        let name = lexical
            .as_path()
            .file_name()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "条目缺少文件名"))?;
        let parent = CanonicalPath::new(parent)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        let parent = self.resolve(&parent)?;
        let canonical = CanonicalPath::new(parent.canonical_path().as_path().join(name))
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        let mut resolved =
            Self::open_identity(canonical.as_path(), false)?.with_lexical(lexical.clone());
        if let Some(origin) = parent.link_origin() {
            resolved = resolved.with_link_origin(origin.clone());
        }
        Ok(resolved)
    }

    fn resolve_write_target(&self, lexical: &CanonicalPath) -> io::Result<ResolvedPath> {
        match dunce::canonicalize(lexical.as_path()) {
            Ok(_) => self.resolve(lexical),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                // 已存在但无法 canonicalize 的最终组件可能是悬空链接；不得替链接落盘。
                match std::fs::symlink_metadata(lexical.as_path()) {
                    Ok(_) => {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "另存为目标是不可解析的既有对象",
                        ));
                    }
                    Err(metadata_error) if metadata_error.kind() == io::ErrorKind::NotFound => {}
                    Err(metadata_error) => return Err(metadata_error),
                }
                let name = lexical.as_path().file_name().ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "另存为目标缺少文件名")
                })?;
                let parent = lexical.as_path().parent().ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "另存为目标缺少父目录")
                })?;
                let parent = dunce::canonicalize(parent)?;
                let target = CanonicalPath::new(parent.join(name))
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
                let resolved = ResolvedPath::new(target, None).with_lexical(lexical.clone());
                Ok(with_link_origin(resolved, lexical.as_path()))
            }
            Err(error) => Err(error),
        }
    }
}
