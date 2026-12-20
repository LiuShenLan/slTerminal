//! 系统文件操作:回收站删除、系统处理器打开与文件树 CRUD/复制。
//!
//! 删除走 `SHFileOperationW` + `FOF_ALLOWUNDO`(照抄点 25):对齐系统回收站,
//! 不提供「永久删除」旁路。打开走 `ShellExecuteW`:文件树双击未命中应用内
//! 路由时交系统默认处理器(「打开路由」末臂)。
//!
//! 新建/重命名是文件树右键菜单的唯一执行体:名字合法性、父目录存在与
//! 已存在判定都在这里统一收口,调用方只做展示层校验。
//!
//! 所有操作都必须无提示、无控制台窗口:树上一次误触不应弹出系统确认框。

use std::io;
use std::path::Path;

/// 回收站删除的系统标志:允许撤销、全静默。
fn recycle_bin_flags() -> u16 {
    use windows_sys::Win32::UI::Shell::{
        FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
    };
    (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI) as u16
}

/// 把路径送进系统回收站(失败 = 权限/占用/路径消失,返回用户可读消息)。
#[allow(dead_code)] // 消费点 = 文件树右键「删除」菜单;本模块用例经注入通道直调。
pub(crate) fn send_to_recycle_bin(path: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt as _;

    // 悬空链接仍是既有条目，删除必须作用于链接对象而不是报缺失。
    if std::fs::symlink_metadata(path).is_err() {
        return Err("路径已不存在".to_owned());
    }
    let mut source: Vec<u16> = path.as_os_str().encode_wide().collect();
    // pFrom 必须是双 NUL 结尾的多字符串。
    source.push(0);
    source.push(0);
    run_recycle_operation(&mut source, |operation| unsafe {
        windows_sys::Win32::UI::Shell::SHFileOperationW(operation)
    })
}

/// 组装并执行一次删除;`run` 是系统调用注入点(测试断言标志位/错误码映射)。
fn run_recycle_operation(
    source: &mut [u16],
    run: impl FnOnce(&mut windows_sys::Win32::UI::Shell::SHFILEOPSTRUCTW) -> i32,
) -> Result<(), String> {
    use std::ptr;
    use windows_sys::Win32::UI::Shell::{FO_DELETE, SHFILEOPSTRUCTW};

    let mut operation = SHFILEOPSTRUCTW {
        hwnd: ptr::null_mut(),
        wFunc: FO_DELETE,
        pFrom: source.as_ptr(),
        pTo: ptr::null(),
        fFlags: recycle_bin_flags(),
        fAnyOperationsAborted: 0,
        hNameMappings: ptr::null_mut(),
        lpszProgressTitle: ptr::null(),
    };
    let code = run(&mut operation);
    if code == 0 && operation.fAnyOperationsAborted == 0 {
        Ok(())
    } else {
        Err(format!("系统拒绝（代码 {code}）"))
    }
}

/// 交给系统默认处理器打开路径(文件树双击的未命中臂)。
pub(crate) fn open_in_system(path: &Path) {
    let _ = try_open_in_system(path);
}

pub(crate) fn try_open_in_system(path: &Path) -> io::Result<()> {
    shell_execute_open(path)
}

/// URL 与本地链接共用同一系统处理程序；错误不携带目标正文。
pub(crate) fn open_url_in_system(url: &str) -> io::Result<()> {
    shell_execute_open(Path::new(url))
}

fn shell_execute_open(path: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt as _;
    use std::ptr;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let wide = |value: &std::ffi::OsStr| -> Vec<u16> {
        value.encode_wide().chain(std::iter::once(0)).collect()
    };
    let file = wide(path.as_os_str());
    let operation = wide(std::ffi::OsStr::new("open"));
    let result = unsafe {
        windows_sys::Win32::UI::Shell::ShellExecuteW(
            ptr::null_mut(),
            operation.as_ptr(),
            file.as_ptr(),
            ptr::null(),
            ptr::null(),
            SW_SHOWNORMAL,
        )
    } as usize;
    if result > 32 {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "系统处理程序拒绝打开（代码 {result}）"
        )))
    }
}

/// 单段名字合法性(Windows 文件/文件夹名)。
///
/// 空名、`.`/`..`、路径分隔符、控制字符、`<>:"|?*`、尾随空格/点与保留
/// 设备名一律拒绝;调用方与平台共用这一份真值,避免两处规则漂移。
pub(crate) fn validate_entry_name(name: &str) -> io::Result<()> {
    let invalid = name.is_empty()
        || name == "."
        || name == ".."
        || name.encode_utf16().count() > 255
        || name.ends_with(' ')
        || name.ends_with('.')
        || name.chars().any(|character| {
            character.is_control()
                || matches!(
                    character,
                    '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'
                )
        });
    if invalid {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Name is not valid on Windows",
        ));
    }
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    let reserved = matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    );
    if reserved {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Name is reserved on Windows",
        ));
    }
    Ok(())
}

/// 校验整条路径的最后一段名字(父目录由 [`ensure_parent_directory`] 负责)。
fn validate_entry_path(path: &Path) -> io::Result<()> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "Path must end with a file or folder name",
            )
        })?;
    validate_entry_name(name)
}

/// 新建条目的父目录必须存在(不自动补建中间层)。
fn ensure_parent_directory(path: &Path) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "Path has no parent directory")
        })?;
    if parent.is_dir() {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            "Parent directory does not exist",
        ))
    }
}

/// 新建空文件;已存在 → `AlreadyExists`,父目录缺失 → `NotFound`。
pub(crate) fn create_file(path: &Path) -> io::Result<()> {
    validate_entry_path(path)?;
    ensure_parent_directory(path)?;
    if path.try_exists()? {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "Path already exists",
        ));
    }
    std::fs::File::create_new(path).map(|_| ())
}

/// 新建单个目录(不递归);错误语义同 [`create_file`]。
pub(crate) fn create_directory(path: &Path) -> io::Result<()> {
    validate_entry_path(path)?;
    ensure_parent_directory(path)?;
    if path.try_exists()? {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "Path already exists",
        ));
    }
    std::fs::create_dir(path)
}

/// 复制普通文件、目录或链接对象；链接只复制 reparse 数据，不递归目标。
/// 文件先写同目录临时文件并 flush，再以不覆盖目标的 rename 提交。
pub(crate) fn copy_path(from: &Path, to: &Path) -> io::Result<()> {
    validate_entry_path(to)?;
    ensure_parent_directory(to)?;
    let metadata = std::fs::symlink_metadata(from)?;
    if is_reparse_point(&metadata) {
        return copy_link_object(from, to);
    }
    if metadata.is_file() {
        copy_file_atomically(from, to)
    } else if metadata.is_dir() {
        copy_directory(from, to)
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "仅支持普通文件与目录",
        ))
    }
}

use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
};

const FSCTL_GET_REPARSE_POINT: u32 = 0x0009_00A8;
const FSCTL_SET_REPARSE_POINT: u32 = 0x0009_00A4;
const MAXIMUM_REPARSE_DATA_BUFFER_SIZE: usize = 16 * 1024;
const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
const IO_REPARSE_TAG_SYMLINK: u32 = 0xA000_000C;

/// 读取链接条目的原始 reparse 数据；非 name-surrogate 标签拒绝。
fn read_reparse_data(path: &Path) -> io::Result<Vec<u8>> {
    use std::os::windows::fs::OpenOptionsExt as _;
    use std::os::windows::io::AsRawHandle as _;
    use windows_sys::Win32::Foundation::GENERIC_READ;
    use windows_sys::Win32::System::IO::DeviceIoControl;

    let file = std::fs::OpenOptions::new()
        .read(true)
        .access_mode(GENERIC_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    let mut buffer = vec![0_u8; MAXIMUM_REPARSE_DATA_BUFFER_SIZE];
    let mut returned = 0_u32;
    // SAFETY: 源句柄有效，输出缓冲区在本栈帧内可写且长度与切片一致。
    let queried = unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            FSCTL_GET_REPARSE_POINT,
            std::ptr::null(),
            0,
            buffer.as_mut_ptr().cast(),
            buffer.len() as u32,
            &raw mut returned,
            std::ptr::null_mut(),
        )
    };
    if queried == 0 {
        return Err(io::Error::last_os_error());
    }
    buffer.truncate(returned as usize);
    let tag = buffer
        .get(..4)
        .map(|bytes| u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "reparse 数据为空"))?;
    if !matches!(tag, IO_REPARSE_TAG_MOUNT_POINT | IO_REPARSE_TAG_SYMLINK) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "仅支持名称代理类链接",
        ));
    }
    Ok(buffer)
}

/// 是否为名称代理类链接（symlink／junction）；其他 reparse 点不按链接授权。
pub(crate) fn is_name_surrogate_link(path: &Path) -> bool {
    read_reparse_data(path).is_ok()
}

/// 设置目标条目的 reparse 数据；目标必须是已创建的空对象。
fn write_reparse_data(path: &Path, data: &[u8]) -> io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt as _;
    use std::os::windows::io::AsRawHandle as _;
    use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
    use windows_sys::Win32::System::IO::DeviceIoControl;

    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .access_mode(GENERIC_READ | GENERIC_WRITE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    let mut returned = 0_u32;
    // SAFETY: 目标句柄有效，输入缓冲区在调用期间存活且长度与切片一致。
    let written = unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            FSCTL_SET_REPARSE_POINT,
            data.as_ptr().cast(),
            data.len() as u32,
            std::ptr::null_mut(),
            0,
            &raw mut returned,
            std::ptr::null_mut(),
        )
    };
    if written == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// 复制链接条目本身：保留链接目标文本、相对标志与 junction/symlink 形态。
fn copy_link_object(from: &Path, to: &Path) -> io::Result<()> {
    if std::fs::symlink_metadata(to).is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "Target path already exists",
        ));
    }
    let data = read_reparse_data(from)?;
    let tag = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
    // 目录 junction 必须由目录对象承载；symlink 依真实目标类型决定。
    let directory = tag == IO_REPARSE_TAG_MOUNT_POINT
        || std::fs::metadata(from).is_ok_and(|metadata| metadata.is_dir());
    if directory {
        std::fs::create_dir(to)?;
    } else {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(to)?;
    }
    if let Err(error) = write_reparse_data(to, &data) {
        let _ = if directory {
            std::fs::remove_dir(to)
        } else {
            std::fs::remove_file(to)
        };
        return Err(error);
    }
    Ok(())
}

pub(crate) fn is_reparse_point(metadata: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt as _;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

/// 打开普通文件且不跟随最终 reparse 点；链接、目录或其他类型一律拒绝。
pub(crate) fn open_regular_file_no_follow(path: &Path) -> io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt as _;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    };

    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    let metadata = file.metadata()?;
    if is_reparse_point(&metadata) || !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "目标不是普通文件",
        ));
    }
    Ok(file)
}

/// 读取普通文件且不跟随最终 reparse 点；链接、目录或其他类型一律拒绝。
pub(crate) fn read_regular_file_no_follow(path: &Path) -> io::Result<Vec<u8>> {
    use std::io::Read as _;

    let mut file = open_regular_file_no_follow(path)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn copy_file_atomically(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt as _;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    };

    if to.try_exists()? {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "Target path already exists",
        ));
    }
    let mut source = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(from)?;
    if is_reparse_point(&source.metadata()?) || !source.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "复制源已不再是普通文件",
        ));
    }
    let parent = to.parent().expect("父目录已校验");
    let temporary = parent.join(format!(".slterm-copy-{}", uuid::Uuid::now_v7()));
    let mut target = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    let result = (|| {
        std::io::copy(&mut source, &mut target)?;
        target.sync_all()?;
        drop(target);
        move_file_without_replacing(&temporary, to)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}

fn copy_directory(from: &Path, to: &Path) -> io::Result<()> {
    let canonical_source = dunce::canonicalize(from)?;
    let parent = to.parent().expect("父目录已校验");
    let canonical_target =
        dunce::canonicalize(parent)?.join(to.file_name().expect("目标名称已校验"));
    if canonical_target.starts_with(&canonical_source) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "目录不得复制到自身或后代",
        ));
    }
    if to.try_exists()? {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "Target path already exists",
        ));
    }
    // 同父临时目录完整构建后不替换提交；失败只清理临时树，不暴露半成品目标。
    let temporary = parent.join(format!(".slterm-copy-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir(&temporary)?;
    let result = copy_directory_contents(from, &temporary)
        .and_then(|()| move_file_without_replacing(&temporary, to));
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&temporary);
    }
    result
}

fn copy_directory_contents(from: &Path, to: &Path) -> io::Result<()> {
    let mut pending = vec![(from.to_path_buf(), to.to_path_buf())];
    while let Some((source, target)) = pending.pop() {
        for entry in std::fs::read_dir(source)? {
            let entry = entry?;
            let source_path = entry.path();
            let metadata = std::fs::symlink_metadata(&source_path)?;
            let target_path = target.join(entry.file_name());
            if is_reparse_point(&metadata) {
                // 目录复制中的链接保留为链接对象，不递归目标内容。
                copy_link_object(&source_path, &target_path)?;
            } else if metadata.is_dir() {
                create_directory(&target_path)?;
                pending.push((source_path, target_path));
            } else if metadata.is_file() {
                copy_file_atomically(&source_path, &target_path)?;
            } else {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "目录含不支持的文件类型",
                ));
            }
        }
    }
    Ok(())
}

/// 重命名/移动条目;源缺失 → `NotFound`,目标已存在 → `AlreadyExists`。
///
/// 预检只负责名称与大小写语义；最终 `MoveFileExW` 不带 REPLACE_EXISTING，
/// 因此目标在预检后出现也只能得到 `AlreadyExists`，不会被竞态覆盖。
/// 唯一放行的是「同一文件换大小写」：二者 canonicalize 后相同。
pub(crate) fn rename_path(from: &Path, to: &Path) -> io::Result<()> {
    rename_path_with_before_move(from, to, || {})
}

fn rename_path_with_before_move(
    from: &Path,
    to: &Path,
    before_move: impl FnOnce(),
) -> io::Result<()> {
    validate_entry_path(to)?;
    if !from.try_exists()? {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "Source path does not exist",
        ));
    }
    if from == to {
        return Ok(());
    }
    if to.try_exists()? {
        let same_entry = from
            .canonicalize()
            .ok()
            .zip(to.canonicalize().ok())
            .is_some_and(|(from, to)| from == to);
        if !same_entry {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Target path already exists",
            ));
        }
    }
    before_move();
    move_file_without_replacing(from, to)
}

fn move_file_without_replacing(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt as _;
    use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_WRITE_THROUGH, MoveFileExW};

    let wide = |path: &Path| {
        path.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect::<Vec<_>>()
    };
    let from = wide(from);
    let to = wide(to);
    // SAFETY: 两个缓冲区均以 NUL 结尾并在调用期间存活，标志明确禁止替换。
    let moved = unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_WRITE_THROUGH) };
    if moved == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod file_operations_tests {
    use super::*;
    use windows_sys::Win32::UI::Shell::{
        FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
    };

    /// FOF_ALLOWUNDO 必须在场(删除对齐回收站),且全程静默。
    #[test]
    fn recycle_flags_allow_undo_without_prompts() {
        let flags = recycle_bin_flags();
        for (flag, name) in [
            (FOF_ALLOWUNDO, "FOF_ALLOWUNDO"),
            (FOF_NOCONFIRMATION, "FOF_NOCONFIRMATION"),
            (FOF_SILENT, "FOF_SILENT"),
            (FOF_NOERRORUI, "FOF_NOERRORUI"),
        ] {
            assert_ne!(flags & flag as u16, 0, "{name} 必须置位");
        }
    }

    /// pFrom 双 NUL、FO_DELETE、静默标志;成功码 0 映射 Ok。
    #[test]
    fn recycle_request_encodes_a_double_nul_terminated_delete() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("victim.txt");
        std::fs::write(&path, b"x").unwrap();
        let expected: Vec<u16> = {
            use std::os::windows::ffi::OsStrExt as _;
            path.as_os_str().encode_wide().collect()
        };
        let mut source = expected.clone();
        source.push(0);
        source.push(0);
        run_recycle_operation(&mut source, |operation| {
            assert_eq!(operation.wFunc, FO_DELETE);
            let observed =
                unsafe { std::slice::from_raw_parts(operation.pFrom, expected.len() + 2) };
            assert_eq!(&observed[..expected.len()], expected.as_slice());
            assert_eq!(&observed[expected.len()..], &[0, 0], "双 NUL 结尾");
            assert_ne!(
                operation.fFlags & FOF_ALLOWUNDO as u16,
                0,
                "系统调用必须带 FOF_ALLOWUNDO"
            );
            0
        })
        .expect("成功码必须映射 Ok");
    }

    /// 错误码与用户取消(aborted)分别映射为用户可读错误。
    #[test]
    fn recycle_errors_map_to_readable_messages() {
        use windows_sys::Win32::UI::Shell::SHFILEOPSTRUCTW;
        let mut source = vec![b'x' as u16, 0, 0];
        let failure = run_recycle_operation(&mut source, |_operation: &mut SHFILEOPSTRUCTW| 5);
        assert!(failure.unwrap_err().contains("代码 5"));

        let aborted = run_recycle_operation(&mut source, |operation| {
            operation.fAnyOperationsAborted = 1;
            0
        });
        assert!(aborted.is_err(), "用户取消不能报成功");
    }

    /// 消失的路径不进入系统调用。
    #[test]
    fn missing_path_is_rejected_before_the_system_call() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("gone.txt");
        let error = send_to_recycle_bin(&path).expect_err("不存在的路径必须拒绝");
        assert_eq!(error, "路径已不存在");
    }

    /// 新建文件/目录真实落盘;文件内容为空。
    #[test]
    fn create_file_and_directory_land_on_disk() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("new.txt");
        create_file(&file).unwrap();
        assert!(file.is_file());
        assert_eq!(std::fs::read(&file).unwrap(), b"");

        let folder = directory.path().join("new_dir");
        create_directory(&folder).unwrap();
        assert!(folder.is_dir());
    }

    /// 已存在与父目录缺失分别映射 `AlreadyExists` / `NotFound`。
    #[test]
    fn create_rejects_existing_paths_and_missing_parents() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("exists.txt");
        std::fs::write(&file, b"x").unwrap();
        assert_eq!(
            create_file(&file).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(
            create_directory(&file).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(
            create_directory(directory.path()).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists,
            "临时目录本身已存在"
        );
        assert_eq!(
            create_file(&directory.path().join("missing/child.txt"))
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
    }

    /// 重命名搬运内容;源缺失与目标已存在分别拒绝。
    #[test]
    fn rename_moves_entries_and_rejects_missing_or_existing_targets() {
        let directory = tempfile::tempdir().unwrap();
        let from = directory.path().join("old.txt");
        let to = directory.path().join("new.txt");
        std::fs::write(&from, b"content").unwrap();
        rename_path(&from, &to).unwrap();
        assert!(!from.exists());
        assert_eq!(std::fs::read(&to).unwrap(), b"content");

        assert_eq!(
            rename_path(&directory.path().join("gone.txt"), &to)
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
        let occupied = directory.path().join("occupied.txt");
        std::fs::write(&occupied, b"y").unwrap();
        assert_eq!(
            rename_path(&to, &occupied).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        // 原名重命名是幂等 no-op,不触碰磁盘。
        rename_path(&to, &to).unwrap();
        assert_eq!(std::fs::read(&to).unwrap(), b"content");
        let case_only = directory.path().join("NEW.txt");
        rename_path(&to, &case_only).unwrap();
        assert_eq!(std::fs::read(&case_only).unwrap(), b"content");
    }

    #[test]
    fn copy_file_preserves_content_and_never_overwrites_a_target() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source.txt");
        let target = directory.path().join("target.txt");
        std::fs::write(&source, b"copy contents").unwrap();

        copy_path(&source, &target).unwrap();

        assert_eq!(std::fs::read(&target).unwrap(), b"copy contents");
        assert_eq!(std::fs::read(&source).unwrap(), b"copy contents");
        assert_eq!(
            copy_path(&source, &target).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(std::fs::read(&target).unwrap(), b"copy contents");
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 2);
    }

    #[test]
    fn copy_directory_recurses_and_preserves_links_as_link_objects() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source");
        let outside = directory.path().join("outside");
        std::fs::create_dir(&source).unwrap();
        std::fs::create_dir(source.join("nested")).unwrap();
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(source.join("nested/file.txt"), b"nested").unwrap();
        std::fs::write(outside.join("secret.txt"), b"outside").unwrap();
        let target = directory.path().join("target");

        copy_path(&source, &target).unwrap();
        assert_eq!(
            std::fs::read(target.join("nested/file.txt")).unwrap(),
            b"nested"
        );

        let status = std::process::Command::new("cmd.exe")
            .args(["/C", "mklink", "/J"])
            .arg(source.join("linked"))
            .arg(&outside)
            .status()
            .unwrap();
        assert!(status.success(), "Windows 必须能创建临时目录 junction");
        let copied = directory.path().join("copied");
        copy_path(&source, &copied).unwrap();
        let copied_link = copied.join("linked");
        assert!(
            std::fs::symlink_metadata(&copied_link)
                .unwrap()
                .file_type()
                .is_symlink(),
            "目录复制必须保留链接对象"
        );
        assert_eq!(
            std::fs::read_link(&copied_link).unwrap(),
            std::fs::read_link(source.join("linked")).unwrap()
        );
        assert_eq!(
            std::fs::read(outside.join("secret.txt")).unwrap(),
            b"outside"
        );
    }

    #[test]
    fn directory_copy_failure_rolls_back_the_partial_target() {
        use std::os::windows::fs::OpenOptionsExt as _;

        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source");
        std::fs::create_dir(&source).unwrap();
        std::fs::write(source.join("a.txt"), b"first").unwrap();
        std::fs::write(source.join("b.txt"), b"second").unwrap();
        let locked = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(source.join("b.txt"))
            .unwrap();
        let target = directory.path().join("target");

        assert!(
            copy_path(&source, &target).is_err(),
            "共享冲突必须使目录复制失败"
        );
        assert!(
            !target.exists(),
            "失败后不得留下半成品目标目录: {:?}",
            std::fs::read_dir(&target).map(|entries| entries
                .map(|entry| entry.unwrap().file_name())
                .collect::<Vec<_>>())
        );
        let leftovers: Vec<_> = std::fs::read_dir(directory.path())
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.file_name())
            .filter(|name| name.to_string_lossy().starts_with(".slterm-copy-"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "失败后不得残留临时目录: {leftovers:?}"
        );
        drop(locked);
        copy_path(&source, &target).expect("释放冲突后复制必须成功");
        assert_eq!(std::fs::read(target.join("b.txt")).unwrap(), b"second");
        let leftovers: Vec<_> = std::fs::read_dir(directory.path())
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.file_name())
            .filter(|name| name.to_string_lossy().starts_with(".slterm-copy-"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "成功后不得残留临时目录: {leftovers:?}"
        );
    }

    #[test]
    fn rename_rejects_a_target_created_after_the_precheck() {
        let directory = tempfile::tempdir().unwrap();
        let from = directory.path().join("from.txt");
        let to = directory.path().join("to.txt");
        std::fs::write(&from, b"source").unwrap();

        let error = rename_path_with_before_move(&from, &to, || {
            std::fs::write(&to, b"concurrent").unwrap();
        })
        .unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&from).unwrap(), b"source");
        assert_eq!(std::fs::read(&to).unwrap(), b"concurrent");
    }

    /// 非法名字在触碰磁盘前就被拒绝;合法 Unicode 名放行。
    #[test]
    fn invalid_names_are_rejected_before_touching_the_disk() {
        for name in [
            "",
            ".",
            "..",
            "a/b",
            "a\\b",
            "bad:name",
            "bad*name",
            "bad?name",
            "CON",
            "NUL.txt",
            "trail.",
            "trail ",
            "line\nbreak",
        ] {
            assert_eq!(
                validate_entry_name(name).unwrap_err().kind(),
                io::ErrorKind::InvalidInput,
                "{name:?} 必须拒绝"
            );
        }
        validate_entry_name("正常 文件-1.txt").unwrap();
        validate_entry_name(&"a".repeat(255)).unwrap();
        assert_eq!(
            validate_entry_name(&"a".repeat(256)).unwrap_err().kind(),
            io::ErrorKind::InvalidInput,
            "UTF-16 码元超过 255 必须拒绝"
        );
        assert_eq!(
            validate_entry_name(&"😀".repeat(128)).unwrap_err().kind(),
            io::ErrorKind::InvalidInput,
            "星平面字符按两个 UTF-16 码元计数"
        );
        validate_entry_name(&format!("{}a", "😀".repeat(127))).unwrap();

        let directory = tempfile::tempdir().unwrap();
        assert_eq!(
            create_file(&directory.path().join("bad?name"))
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
        assert!(!directory.path().join("bad?name").exists());
    }
}
