//! settings.json 读写适配层:写通道 = 白名单校验 → 段级浅合并
//! → 原子写 → .bak;读侧 = 缺失/损坏/正常三态。
//!
//! 分层:值模型与键注册表归 `slterm-settings`(零生产依赖);保存锁、.bak、
//! 损坏 quarantine 等硬机制只在本层。仓内唯一设置写入口 =
//! [`save_settings_blocking`](过渡的裸 `persist_keys` 已由本模块取代,
//! 契约语义不变:读-改-写浅合并、未知段保留、损坏禁覆盖、1MB 上限)。
//!
//! 损坏三态(与 session 同纪律:读侧回退、写侧拒绝):
//! - 缺失 → 默认值,不标记;
//! - 损坏 → 原文件 quarantine 为 `settings.corrupted-<stamp>.json`
//!   (多代隔离,不覆盖上一份诊断件),再尝试 .bak 重建;
//! - 正常 → 读取返回。
//!
//! 损坏文件绝不原地修复式覆盖:先隔离保留诊断材料,重建只发生在损坏件
//! 已移走之后;隔离失败则保留原文件、拒绝重建。

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use slterm_settings::json::{self, Value};
use slterm_settings::keys;
use slterm_settings::{MAX_PERSIST_BYTES, RawSettings, RuntimeSettings};

fn settings_path() -> PathBuf {
    crate::platform::dirs::app_paths().settings_path()
}

/// 当前设置文件格式版本；写入时落盘，读取时拒绝更高版本。
pub(crate) const CURRENT_SETTINGS_VERSION: u64 = 1;
const SETTINGS_VERSION_KEY: &str = "settings_version";

/// settings.json 读侧结果。`corrupted = true` 表示数据来自 .bak 或
/// 默认回退(损坏原件已隔离)；`unsupported_version` 表示文件由更新版本
/// 的程序写入，读取回退默认值且写通道拒绝覆盖。
pub(crate) struct LoadResult {
    pub(crate) data: RawSettings,
    pub(crate) corrupted: bool,
    pub(crate) unsupported_version: Option<u64>,
}

/// 保存锁:串行化「读-合并-写」全程,消除并发 persist 的 Windows 句柄
/// 占用冲突(杀软实时扫描窗口为残余偶发源)。锁内 panic 后的毒化不扩大
/// 为进程级故障——后续写入继续持锁执行。
static SAVE_LOCK: Mutex<()> = Mutex::new(());

fn lock_save() -> MutexGuard<'static, ()> {
    SAVE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 后台消费者的宽容读取：文件缺失、损坏或读取失败均回退默认。
pub(crate) fn load_runtime_settings() -> RuntimeSettings {
    load_runtime_settings_at(&settings_path())
}

/// 设置运行值初始化：宽容读取原始值树（含未知段），供全局写队列持有。
pub(crate) fn load_raw_settings_lenient() -> RawSettings {
    load_raw_settings_lenient_at(&settings_path())
}

/// 宽容读取：文件缺失、IO 失败、损坏或更高版本都回退空树；解析只经值层。
fn load_raw_settings_lenient_at(path: &Path) -> RawSettings {
    let Ok(bytes) = std::fs::read(path) else {
        return RawSettings::default();
    };
    let Ok(tree) = json::parse(&bytes) else {
        return RawSettings::default();
    };
    if !matches!(tree, Value::Object(_)) {
        return RawSettings::default();
    }
    match settings_version(&tree) {
        SettingsVersion::Valid(version) if version > CURRENT_SETTINGS_VERSION => {
            RawSettings::default()
        }
        SettingsVersion::Invalid => RawSettings::default(),
        SettingsVersion::Missing | SettingsVersion::Valid(_) => {
            RawSettings::from_json_bytes(&bytes)
        }
    }
}

/// 授权路径（安装器）的严格读取：缺失 = 空树，IO 错误与损坏 = Err；
/// 更高版本只读回退默认空树，不驱动任何运行行为。
/// 文件读取归 application，值层只解析字节。
pub(crate) fn load_raw_settings_strict_at(path: &Path) -> io::Result<RawSettings> {
    match std::fs::read(path) {
        Ok(bytes) => {
            let tree = json::parse(&bytes)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
            if !matches!(tree, Value::Object(_)) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "设置文档根必须是对象",
                ));
            }
            match settings_version(&tree) {
                SettingsVersion::Valid(version) if version > CURRENT_SETTINGS_VERSION => {
                    Ok(RawSettings::default())
                }
                SettingsVersion::Invalid => Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "设置文件版本字段非法",
                )),
                SettingsVersion::Missing | SettingsVersion::Valid(_) => {
                    RawSettings::try_from_json_bytes(&bytes)
                }
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(RawSettings::default()),
        Err(error) => Err(error),
    }
}

fn load_runtime_settings_at(path: &Path) -> RuntimeSettings {
    RuntimeSettings::from_raw(&load_raw_settings_lenient_at(path))
}

/// 读取设置(生产入口)。IO 错误向上传播,不把权限/磁盘故障当默认值。
pub(crate) fn load_settings() -> io::Result<LoadResult> {
    load_settings_at(&settings_path())
}

/// 显式路径读入口(测试注入与工作区导入共用)。
///
/// 损坏恢复会隔离并重建文件，必须与保存在同一把进程锁内完成，避免把
/// 并发保存刚写入的有效文档当作损坏材料隔离。
pub(crate) fn load_settings_at(path: &Path) -> io::Result<LoadResult> {
    let _guard = lock_save();
    load_settings_locked_at(path)
}

#[cfg(test)]
static LOAD_SETTINGS_ATTEMPTS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

#[cfg(test)]
pub(crate) fn load_settings_attempts_for_test() -> usize {
    LOAD_SETTINGS_ATTEMPTS.load(std::sync::atomic::Ordering::Relaxed)
}

fn load_settings_locked_at(path: &Path) -> io::Result<LoadResult> {
    #[cfg(test)]
    LOAD_SETTINGS_ATTEMPTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(LoadResult {
                data: RawSettings::default(),
                corrupted: false,
                unsupported_version: None,
            });
        }
        Err(error) => {
            return Err(io::Error::new(
                error.kind(),
                format!("读取设置失败: {error}"),
            ));
        }
    };
    match json::parse(&bytes) {
        Ok(ref value @ Value::Object(_)) => match settings_version(value) {
            SettingsVersion::Valid(version) if version > CURRENT_SETTINGS_VERSION => {
                Ok(LoadResult {
                    data: RawSettings::default(),
                    corrupted: false,
                    unsupported_version: Some(version),
                })
            }
            SettingsVersion::Missing | SettingsVersion::Valid(_) => Ok(LoadResult {
                data: RawSettings::from_json_bytes(&bytes),
                corrupted: false,
                unsupported_version: None,
            }),
            // 版本字段存在但不是非负整数：视为损坏。
            SettingsVersion::Invalid => Ok(recover_corrupted(path)),
        },
        // 解析失败或根非对象都算损坏:设置文档的根形态是对象。
        Ok(_) | Err(_) => Ok(recover_corrupted(path)),
    }
}

/// 根级版本字段的三态：缺失、合法非负整数、非法（按损坏处理）。
enum SettingsVersion {
    Missing,
    Valid(u64),
    Invalid,
}

fn settings_version(tree: &Value) -> SettingsVersion {
    match tree.get(SETTINGS_VERSION_KEY) {
        None => SettingsVersion::Missing,
        Some(Value::Number(number)) if *number >= 0.0 && number.fract() == 0.0 => {
            SettingsVersion::Valid(*number as u64)
        }
        Some(_) => SettingsVersion::Invalid,
    }
}

/// 写通道(生产入口):更新项为注册表 leaf 键或域外段名。
pub(crate) fn save_settings_blocking(updates: &[(&str, Value)]) -> io::Result<()> {
    save_settings_blocking_at(&settings_path(), updates)
}

/// 显式路径写入口:校验 → 保存锁 → 读现有 → 段级浅合并 → 大小上限 →
/// .bak 备份 → 临时文件 + 原子替换。
pub(crate) fn save_settings_blocking_at(path: &Path, updates: &[(&str, Value)]) -> io::Result<()> {
    validate_updates(updates)?;
    let _guard = lock_save();
    save_merged_locked(path, updates)
}

/// 导入等显式写成功结果；陈旧自动保存批次在锁内发现代次已过期时跳过。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GuardedSaveOutcome {
    Saved,
    SkippedStale,
}

/// 自动保存批次的代次闸门写入：代次检查与读改写在同一把 `SAVE_LOCK` 内。
pub(crate) fn save_settings_blocking_if_current(
    updates: &[(&str, Value)],
    generation: &AtomicU64,
    expected: u64,
) -> io::Result<GuardedSaveOutcome> {
    save_settings_blocking_if_current_at(&settings_path(), updates, generation, expected)
}

pub(crate) fn save_settings_blocking_if_current_at(
    path: &Path,
    updates: &[(&str, Value)],
    generation: &AtomicU64,
    expected: u64,
) -> io::Result<GuardedSaveOutcome> {
    validate_updates(updates)?;
    let _guard = lock_save();
    if generation.load(Ordering::SeqCst) != expected {
        return Ok(GuardedSaveOutcome::SkippedStale);
    }
    save_merged_locked(path, updates)?;
    Ok(GuardedSaveOutcome::Saved)
}

/// 与保存通道共用同一把进程锁:恢复默认等非保存写路径必须包在这里,
/// 避免与并发保存的「读-合并-写」交错导致丢失更新。
pub(crate) fn with_save_lock<T>(operation: impl FnOnce() -> T) -> T {
    let _guard = lock_save();
    operation()
}

static RESET_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// 恢复默认设置：与保存通道共用同一把锁；原文备份、主文件写与审计都在
/// application 写通道内完成，值层只提供纯重置投影。
/// 重置当前设置文件为默认值（先备份原件）；高版本只读场景的显式出口。
pub(crate) fn restore_default_settings() -> io::Result<Option<PathBuf>> {
    restore_default_settings_at(&settings_path())
}

pub(crate) fn restore_default_settings_at(path: &Path) -> io::Result<Option<PathBuf>> {
    let result = with_save_lock(|| restore_default_settings_locked(path));
    if result.is_err() {
        crate::audit::audit_settings_reset_rejected(path);
    }
    result
}

fn restore_default_settings_locked(path: &Path) -> io::Result<Option<PathBuf>> {
    // 与保存通道同一大小上限：恢复默认不得把超限文件原样重写放大。
    match std::fs::metadata(path) {
        Ok(metadata) if metadata.len() > MAX_PERSIST_BYTES as u64 => {
            return Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                "设置文件超过 1MB 上限，拒绝恢复默认",
            ));
        }
        _ => {}
    }
    // 损坏文件直接报错,不覆盖(读侧宽容、写侧拒绝的刻意不对称)。
    let original = match std::fs::read(path) {
        Ok(bytes) => Some(match json::parse(&bytes) {
            Ok(tree @ Value::Object(_)) => tree,
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("读取设置失败: {} 根不是对象, 恢复默认中止", path.display()),
                ));
            }
            Err(error) => {
                return Err(io::Error::new(io::ErrorKind::InvalidData, error));
            }
        }),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    // 无文件 = 无可重置,不动盘。
    let Some(tree) = original else {
        return Ok(None);
    };
    if matches!(settings_version(&tree), SettingsVersion::Invalid) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "设置文件版本字段非法, 恢复默认中止",
        ));
    }
    let mut restored = slterm_settings::default_settings_tree(&tree)?;
    // 显式恢复默认是版本只读的出口：写回当前支持版本，解除后续拒绝覆盖。
    restored.set(
        SETTINGS_VERSION_KEY,
        Value::Number(CURRENT_SETTINGS_VERSION as f64),
    );
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let sequence = RESET_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let suffix = format!("{timestamp}-{}-{sequence}", std::process::id());
    let backup = path.with_extension(format!("before-reset-{suffix}.bak"));
    // 原文备份与主写入同一原子原语；主写入另经审计包装。
    crate::atomic_file::write(&backup, json::to_string_pretty(&tree).as_bytes())?;
    let text = json::to_string_pretty(&restored);
    if text.len() > MAX_PERSIST_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::FileTooLarge,
            "恢复默认失败: 数据超过 1MB 上限",
        ));
    }
    crate::audit::write_settings_reset(path, &text, "settings_store::restore_default_settings_at")?;
    Ok(Some(backup))
}

/// 持锁后的读-合并-写主体。
fn save_merged_locked(path: &Path, updates: &[(&str, Value)]) -> io::Result<()> {
    let existing = read_existing(path)?;
    match settings_version(&existing) {
        SettingsVersion::Valid(version) if version > CURRENT_SETTINGS_VERSION => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "设置文件版本 {version} 高于当前程序支持的 {CURRENT_SETTINGS_VERSION}，拒绝覆盖"
                ),
            ));
        }
        SettingsVersion::Invalid => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "设置文件版本字段非法，拒绝覆盖".to_owned(),
            ));
        }
        SettingsVersion::Missing | SettingsVersion::Valid(_) => {}
    }
    let mut merged = slterm_settings::apply_updates(&existing, updates);
    merged.set(
        SETTINGS_VERSION_KEY,
        Value::Number(CURRENT_SETTINGS_VERSION as f64),
    );
    let text = json::to_string_pretty(&merged);
    if text.len() > MAX_PERSIST_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::FileTooLarge,
            "保存设置失败: 数据超过 1MB 上限",
        ));
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // 备份兜底:旧文件经原子替换写为 .bak,失败只告警——备份不阻断主写入。
    if path.is_file()
        && let Err(error) = backup_existing(path)
    {
        log::warn!("settings .bak 备份失败: {error}");
    }
    // 设置写唯一路径 = 审计包装(operation/source/result 留痕)。
    crate::audit::write_settings(path, &text, "settings_store::save_merged_locked")
}

/// 主写入前的旧文档备份；备份自身也经临时文件+原子替换。
fn backup_existing(path: &Path) -> io::Result<()> {
    let bytes = std::fs::read(path)?;
    crate::atomic_file::write(&backup_path(path), &bytes)
}

/// 白名单与值域校验:更新键必须是注册表 leaf 键或域外段名，值必须通过
/// 字段校验器或所属域段解码形态；非法项拒绝落盘。
fn validate_updates(updates: &[(&str, Value)]) -> io::Result<()> {
    for (key, value) in updates {
        if keys::lookup(key).is_none() && !keys::is_external_segment(key) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("保存设置失败: 键不在白名单内: {key}"),
            ));
        }
        if !slterm_settings::update_is_valid(key, value) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("保存设置失败: 值不在合法域内: {key}"),
            ));
        }
    }
    Ok(())
}

/// 写通道读法:缺失 = 首次启动(空树);IO/解析/根形态错误一律 Err 传播,
/// 损坏文件不会被 incoming 整体覆盖。
fn read_existing(path: &Path) -> io::Result<Value> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Value::empty_object()),
        Err(error) => {
            return Err(io::Error::new(
                error.kind(),
                format!("读取设置失败: {error}"),
            ));
        }
    };
    match json::parse(&bytes) {
        Ok(tree @ Value::Object(_)) => Ok(tree),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("读取设置失败: {} 根不是对象, 保存中止", path.display()),
        )),
        Err(error) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("读取设置失败: {} 损坏, 保存中止: {error}", path.display()),
        )),
    }
}

/// 损坏恢复:隔离原件 → 尝试 .bak 重建 → 失败回默认。
/// 隔离失败时保留原文件并拒绝重建(损坏禁覆盖)。
fn recover_corrupted(path: &Path) -> LoadResult {
    if quarantine(path).is_none() {
        log::warn!("settings.json 损坏且隔离失败;保留原文件, 不做重建");
        return LoadResult {
            data: RawSettings::default(),
            corrupted: true,
            unsupported_version: None,
        };
    }
    let Some(backup) = read_backup_tree(path) else {
        return LoadResult {
            data: RawSettings::default(),
            corrupted: true,
            unsupported_version: None,
        };
    };
    // 备份数据重整为 pretty 形态重建主文件;损坏原件已在 quarantine 中保留。
    let text = json::to_string_pretty(&backup);
    if text.len() > MAX_PERSIST_BYTES {
        log::warn!("settings.json .bak 超过 1MB 上限, 拒绝重建");
        return LoadResult {
            data: RawSettings::default(),
            corrupted: true,
            unsupported_version: None,
        };
    }
    // 损坏恢复重建同样经审计包装(唯一写路径)。
    if let Err(error) =
        crate::audit::write_settings(path, &text, "settings_store::recover_corrupted")
    {
        log::warn!("settings.json 从 .bak 重建失败: {error}");
    }
    LoadResult {
        data: RawSettings::from_json_bytes(text.as_bytes()),
        corrupted: true,
        unsupported_version: None,
    }
}

/// 隔离损坏文件:`settings.json` → `settings.corrupted-<stamp>.json`
/// (同目录原子改名,与 session 的 `session.crashed.json` 同形态)。
/// 多代隔离:纳秒时间戳区分每次损坏;同 stamp 冲突时追加序号。
/// 返回隔离文件路径;改名失败保留原文件。
fn quarantine(path: &Path) -> Option<PathBuf> {
    quarantine_at(path, now_stamp())
}

/// 纳秒时间戳(相对 UNIX_EPOCH);系统时钟早于纪元时回退 0。
fn now_stamp() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0)
}

/// 显式 stamp 入口:测试可注入确定性时间戳。
fn quarantine_at(path: &Path, stamp: u128) -> Option<PathBuf> {
    let stem = path.file_stem()?.to_str()?;
    let mut sequence = 0u32;
    let target = loop {
        let candidate = if sequence == 0 {
            path.with_file_name(format!("{stem}.corrupted-{stamp}.json"))
        } else {
            path.with_file_name(format!("{stem}.corrupted-{stamp}-{sequence}.json"))
        };
        // 同 stamp 已有隔离件时追加序号,绝不覆盖上一代诊断材料。
        if !candidate.exists() {
            break candidate;
        }
        sequence = sequence.checked_add(1)?;
    };
    std::fs::rename(path, &target).ok()?;
    Some(target)
}

/// .bak 可用的判据 = 不超上限、可读、解析为对象且版本不超前或非法；
/// 双损或超限时返回 None。
fn read_backup_tree(path: &Path) -> Option<Value> {
    let backup = backup_path(path);
    let metadata = std::fs::metadata(&backup).ok()?;
    if metadata.len() > MAX_PERSIST_BYTES as u64 {
        return None;
    }
    let bytes = std::fs::read(&backup).ok()?;
    let tree = match json::parse(&bytes) {
        Ok(tree @ Value::Object(_)) => tree,
        Ok(_) | Err(_) => return None,
    };
    match settings_version(&tree) {
        SettingsVersion::Valid(version) if version > CURRENT_SETTINGS_VERSION => None,
        SettingsVersion::Invalid => None,
        SettingsVersion::Missing | SettingsVersion::Valid(_) => Some(tree),
    }
}

/// 同名 `.bak` 路径(与旧便携写通道同名,便于手工排障)。
fn backup_path(path: &Path) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_default();
    name.push(".bak");
    path.with_file_name(name)
}

#[cfg(test)]
mod settings_store_tests {
    use super::*;
    use slterm_settings::{AgentHook, BellModeName, RuntimeSettings, ThemeName};

    fn fixture() -> (tempfile::TempDir, PathBuf) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        (directory, path)
    }

    fn write_json(path: &Path, text: &str) {
        std::fs::write(path, text).unwrap();
    }

    fn read_tree(path: &Path) -> Value {
        json::parse(&std::fs::read(path).unwrap()).unwrap()
    }

    #[test]
    fn runtime_settings_explicit_path_load_is_lenient_per_file() {
        let (_directory, path) = fixture();
        write_json(&path, r#"{"appearance":{"theme":"Nord"}}"#);
        assert_eq!(load_runtime_settings_at(&path).theme, ThemeName::Nord);

        write_json(&path, "{ not json");
        assert_eq!(load_runtime_settings_at(&path).theme, ThemeName::Linear);
        assert_eq!(
            load_runtime_settings_at(&path.with_file_name("missing.json")).theme,
            ThemeName::Linear
        );
    }

    /// 当前目录下的多代隔离件(按文件名排序)。
    fn quarantine_files(directory: &Path) -> Vec<PathBuf> {
        let mut files: Vec<PathBuf> = std::fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| {
                        name.starts_with("settings.corrupted-") && name.ends_with(".json")
                    })
            })
            .collect();
        files.sort();
        files
    }

    // ---- 写通道:校验/浅合并/原子写/.bak ----

    /// 防复发:外部写路径(恢复默认)与保存通道共用同一把锁,不得并发进入。
    #[test]
    fn external_writers_share_the_save_lock() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        static ACTIVE: AtomicUsize = AtomicUsize::new(0);
        static PEAK: AtomicUsize = AtomicUsize::new(0);
        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            for _ in 0..2 {
                scope.spawn(|| {
                    barrier.wait();
                    with_save_lock(|| {
                        let now = ACTIVE.fetch_add(1, Ordering::SeqCst) + 1;
                        PEAK.fetch_max(now, Ordering::SeqCst);
                        std::thread::sleep(std::time::Duration::from_millis(20));
                        ACTIVE.fetch_sub(1, Ordering::SeqCst);
                    });
                });
            }
        });
        assert_eq!(PEAK.load(Ordering::SeqCst), 1, "保存锁必须串行化外部写路径");
    }

    /// 损坏读取的隔离与重建必须等待同一把保存锁，不得与并发保存交错。
    #[test]
    fn corrupt_recovery_waits_for_save_lock() {
        let (directory, path) = fixture();
        write_json(&path, "{ not json");
        let worker_path = path.clone();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let handle = scope.spawn(move || {
                started_tx.send(()).unwrap();
                done_tx.send(load_settings_at(&worker_path)).unwrap();
            });
            with_save_lock(|| {
                started_rx.recv().unwrap();
                assert!(
                    done_rx
                        .recv_timeout(std::time::Duration::from_millis(150))
                        .is_err(),
                    "损坏恢复必须等待保存锁"
                );
            });
            let loaded = done_rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap()
                .unwrap();
            assert!(loaded.corrupted);
            assert_eq!(quarantine_files(directory.path()).len(), 1);
            assert!(!path.exists());
            handle.join().unwrap();
        });
    }

    /// 恢复默认：原文先原件备份，再由唯一设置写通道原子替换；缺失 no-op、
    /// 损坏拒绝覆盖。
    #[test]
    fn reset_backs_up_original_and_rejects_corruption_or_absence() {
        let (_directory, path) = fixture();
        assert_eq!(restore_default_settings_at(&path).unwrap(), None);
        assert!(!path.exists(), "缺失文件不得凭空创建");

        let corrupt = "{ not json";
        write_json(&path, corrupt);
        assert!(restore_default_settings_at(&path).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), corrupt);

        for non_object in ["[1, 2, 3]", "null", "\"text\"", "42"] {
            write_json(&path, non_object);
            let error = restore_default_settings_at(&path).expect_err("非对象根必须拒绝");
            assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{non_object}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), non_object);
            let backups: Vec<_> = std::fs::read_dir(path.parent().unwrap())
                .unwrap()
                .filter_map(|entry| entry.ok())
                .filter(|entry| {
                    entry
                        .file_name()
                        .to_string_lossy()
                        .starts_with("settings.before-reset-")
                })
                .collect();
            assert!(backups.is_empty(), "非对象根不得产生备份: {backups:?}");
        }

        write_json(
            &path,
            "{\n  \"appearance\": {\"theme\": \"Nord\"},\n  \"handmade\": {\"note\": \"keep\"}\n}\n",
        );
        let backup = restore_default_settings_at(&path)
            .unwrap()
            .expect("原文备份必须产生");
        assert!(
            backup
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("settings.before-reset-"),
            "{backup:?}"
        );
        let original = read_tree(&backup);
        assert_eq!(
            original
                .get("appearance")
                .unwrap()
                .get("theme")
                .unwrap()
                .as_str(),
            Some("Nord")
        );
        let current = read_tree(&path);
        assert!(
            current.get("appearance").unwrap().get("theme").is_none(),
            "已知键已移除"
        );
        assert!(
            current.get("handmade").unwrap().get("note").is_some(),
            "未知段原样保留"
        );
    }

    /// 非法版本字段属于损坏设置：恢复默认必须拒绝且零改写。
    #[test]
    fn reset_rejects_invalid_version_without_touching_disk() {
        let (directory, path) = fixture();
        for corrupt in [
            r#"{"settings_version":"bad"}"#,
            r#"{"settings_version":-1}"#,
            r#"{"settings_version":1.5}"#,
        ] {
            write_json(&path, corrupt);
            let error = restore_default_settings_at(&path).expect_err("非法版本必须拒绝");
            assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{corrupt}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), corrupt);
            assert!(
                std::fs::read_dir(directory.path())
                    .unwrap()
                    .all(|entry| !entry
                        .unwrap()
                        .file_name()
                        .to_string_lossy()
                        .starts_with("settings.before-reset-")),
                "拒绝时不得产生备份"
            );
        }
    }

    /// 高版本文件在所有运行读取入口都回退默认，不驱动任何行为。
    #[test]
    fn higher_settings_version_lenient_reads_fall_back_to_defaults() {
        let (_directory, path) = fixture();
        write_json(
            &path,
            r#"{"settings_version":99,"appearance":{"theme":"Nord"},"keybind":[{"combo":"ctrl+x","action":"cut"}]}"#,
        );
        let lenient = load_raw_settings_lenient_at(&path);
        assert_eq!(lenient.value("theme"), None);
        assert!(lenient.external_segment(keys::KEYBIND_SEGMENT).is_none());
        assert_eq!(load_runtime_settings_at(&path).theme, ThemeName::Linear);
        let strict = load_raw_settings_strict_at(&path).unwrap();
        assert_eq!(strict.value("theme"), None);
        assert!(strict.external_segment(keys::KEYBIND_SEGMENT).is_none());
    }

    /// 恢复默认是高版本只读的显式出口：改写为当前版本并恢复可保存。
    #[test]
    fn reset_high_version_unlocks_writing() {
        let (_directory, path) = fixture();
        write_json(
            &path,
            r#"{"settings_version":99,"appearance":{"theme":"Nord"}}"#,
        );
        let backup = restore_default_settings_at(&path)
            .unwrap()
            .expect("高版本重置必须保留原文备份");
        assert_eq!(
            read_tree(&backup).get("settings_version").unwrap().as_f64(),
            Some(99.0),
            "备份必须保留原始高版本事实"
        );
        assert_eq!(
            read_tree(&path).get("settings_version").unwrap().as_f64(),
            Some(CURRENT_SETTINGS_VERSION as f64)
        );
        let loaded = load_settings_at(&path).unwrap();
        assert_eq!(loaded.unsupported_version, None);
        assert!(!loaded.corrupted);
        save_settings_blocking_at(&path, &[("theme", Value::String("Nord".into()))]).unwrap();
        assert_eq!(
            load_settings_at(&path).unwrap().data.value("theme"),
            Some("Nord")
        );
    }

    /// 超过 1MiB 的 .bak 不得在损坏恢复路径写入 settings.json。
    #[test]
    fn oversized_backup_is_rejected_during_corruption_recovery() {
        let (directory, path) = fixture();
        let huge = "x".repeat(MAX_PERSIST_BYTES + 1);
        write_json(
            &backup_path(&path),
            &format!(r#"{{"handmade":{{"note":"{huge}"}}}}"#),
        );
        write_json(&path, "{ not json");
        let loaded = load_settings_at(&path).unwrap();
        assert!(loaded.corrupted);
        assert_eq!(loaded.data.value("theme"), None);
        assert!(!path.exists(), "超限备份不得重建 settings.json");
        assert_eq!(quarantine_files(directory.path()).len(), 1);
    }

    /// 高版本设置文件：读取标记不支持，写通道拒绝覆盖且不隔离。
    #[test]
    fn higher_settings_version_is_read_only_and_never_overwritten() {
        let (directory, path) = fixture();
        write_json(
            &path,
            r#"{"settings_version": 99, "appearance":{"theme":"Nord"}}"#,
        );
        let loaded = load_settings_at(&path).unwrap();
        assert!(!loaded.corrupted);
        assert_eq!(loaded.unsupported_version, Some(99));
        assert!(
            quarantine_files(directory.path()).is_empty(),
            "高版本文件不得被隔离"
        );

        let error = save_settings_blocking_at(&path, &[("theme", Value::String("Linear".into()))])
            .unwrap_err();
        assert!(error.to_string().contains("版本"), "{error}");
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("\"settings_version\": 99"),
            "拒绝覆盖必须保留原文件"
        );
    }

    /// 写入补当前版本字段；无版本字段的旧文件按当前版本读取。
    #[test]
    fn settings_writes_stamp_the_current_version() {
        let (_directory, path) = fixture();
        write_json(&path, r#"{"appearance":{"theme":"Nord"}}"#);
        save_settings_blocking_at(&path, &[("theme", Value::String("Linear".into()))]).unwrap();
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("\"settings_version\": 1"),
            "写通道必须补当前版本字段"
        );
        assert_eq!(load_settings_at(&path).unwrap().unsupported_version, None);
    }

    #[test]
    fn validation_rejects_unknown_keys_without_touching_disk() {
        let (directory, path) = fixture();
        let error = save_settings_blocking_at(&path, &[("handmade_section", Value::Bool(true))])
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(error.to_string().contains("不在白名单内"));
        assert!(!path.exists(), "校验失败不得落盘");
        assert!(
            !directory.path().join("settings.json.bak").exists(),
            "校验失败不得产生 .bak"
        );
    }

    #[test]
    fn writes_merge_per_segment_and_preserve_unknown_sections() {
        let (_directory, path) = fixture();
        write_json(
            &path,
            "{\n  \"appearance\": {\n    \"theme\": \"Nord\",\n    \"font_size\": 18\n  },\n  \"handmade\": {\n    \"note\": \"keep\"\n  }\n}\n",
        );
        save_settings_blocking_at(
            &path,
            &[
                ("font_size", Value::Number(16.0)),
                ("scrollback_lines", Value::Number(50000.0)),
            ],
        )
        .unwrap();
        let tree = read_tree(&path);
        let appearance = tree.get("appearance").unwrap();
        assert_eq!(appearance.get("theme").unwrap().as_str(), Some("Nord"));
        assert_eq!(appearance.get("font_size").unwrap().as_f64(), Some(16.0));
        assert_eq!(
            tree.get("scrolling")
                .unwrap()
                .get("scrollback_lines")
                .unwrap()
                .as_f64(),
            Some(50000.0)
        );
        assert_eq!(
            tree.get("handmade").unwrap().get("note").unwrap().as_str(),
            Some("keep"),
            "未知段必须原样保留"
        );
    }

    #[test]
    fn atomic_write_leaves_only_the_document_and_its_backup() {
        let (directory, path) = fixture();
        save_settings_blocking_at(&path, &[("font_size", Value::Number(14.0))]).unwrap();
        save_settings_blocking_at(&path, &[("theme", Value::String("Nord".into()))]).unwrap();
        let mut names: Vec<String> = std::fs::read_dir(directory.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        names.sort();
        assert_eq!(
            names,
            ["settings.json", "settings.json.bak"],
            "原子替换不得残留临时文件"
        );
    }

    #[test]
    fn backup_copies_the_previous_document_before_replace() {
        let (_directory, path) = fixture();
        save_settings_blocking_at(&path, &[("theme", Value::String("Nord".into()))]).unwrap();
        let first = std::fs::read(&path).unwrap();
        save_settings_blocking_at(&path, &[("font_size", Value::Number(16.0))]).unwrap();
        assert_eq!(
            std::fs::read(backup_path(&path)).unwrap(),
            first,
            ".bak 应是替换前的完整旧文档"
        );
    }

    #[test]
    fn corrupt_existing_document_is_rejected_and_left_untouched() {
        let (_directory, path) = fixture();
        let corrupt = "{ not json";
        write_json(&path, corrupt);
        let error = save_settings_blocking_at(&path, &[("theme", Value::String("Nord".into()))])
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("损坏"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), corrupt);
        assert!(!backup_path(&path).exists(), "保存中止不得产生 .bak");
    }

    #[test]
    fn non_object_root_is_treated_as_corrupt_on_write() {
        let (_directory, path) = fixture();
        write_json(&path, "[1, 2, 3]");
        let error = save_settings_blocking_at(&path, &[("theme", Value::String("Nord".into()))])
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "[1, 2, 3]");
    }

    #[test]
    fn oversized_documents_are_rejected_without_writing() {
        let (_directory, path) = fixture();
        let huge = "x".repeat(MAX_PERSIST_BYTES);
        let error =
            save_settings_blocking_at(&path, &[("font_family", Value::String(huge))]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::FileTooLarge);
        assert!(!path.exists());
    }

    #[test]
    fn external_segments_are_accepted_and_replaced_whole() {
        let (_directory, path) = fixture();
        let keybind = |combo: &str, action: &str| {
            Value::Array(vec![Value::Object(vec![
                ("combo".into(), Value::String(combo.into())),
                ("action".into(), Value::String(action.into())),
            ])])
        };
        let first = keybind("ctrl+shift+c", "copy");
        let second = keybind("ctrl+x", "cut");
        let modes = Value::Object(vec![("inherit_cursor".into(), Value::Bool(true))]);
        save_settings_blocking_at(&path, &[(keys::KEYBIND_SEGMENT, first)]).unwrap();
        save_settings_blocking_at(
            &path,
            &[
                (keys::KEYBIND_SEGMENT, second.clone()),
                (keys::CONPTY_INPUT_MODES_SEGMENT, modes.clone()),
            ],
        )
        .unwrap();
        let tree = read_tree(&path);
        assert_eq!(
            tree.get(keys::KEYBIND_SEGMENT),
            Some(&second),
            "keybind 段整表替换,不与旧数组浅合并"
        );
        assert_eq!(tree.get(keys::CONPTY_INPUT_MODES_SEGMENT), Some(&modes));
    }

    #[test]
    fn concurrent_writers_are_serialized_and_keep_both_updates() {
        let (_directory, path) = fixture();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let handles: Vec<_> = [
            ("theme", Value::String("Nord".into())),
            ("scroll_speed", Value::Number(2.0)),
        ]
        .into_iter()
        .map(|(key, value)| {
            let path = path.clone();
            let barrier = std::sync::Arc::clone(&barrier);
            std::thread::spawn(move || {
                barrier.wait();
                save_settings_blocking_at(&path, &[(key, value)])
            })
        })
        .collect();
        for handle in handles {
            handle.join().unwrap().unwrap();
        }
        let tree = read_tree(&path);
        assert_eq!(
            tree.get("appearance")
                .unwrap()
                .get("theme")
                .unwrap()
                .as_str(),
            Some("Nord")
        );
        assert_eq!(
            tree.get("scrolling")
                .unwrap()
                .get("scroll_speed")
                .unwrap()
                .as_f64(),
            Some(2.0),
            "保存锁应串行化读-合并-写,两笔更新都保留"
        );
    }

    #[test]
    fn saved_values_round_trip_through_runtime_settings() {
        let (_directory, path) = fixture();
        save_settings_blocking_at(
            &path,
            &[
                ("theme", Value::String("Nord".into())),
                ("font_size", Value::Number(16.0)),
                ("scrollback_lines", Value::Number(50000.0)),
                ("bell", Value::String("audible".into())),
                ("restore_session", Value::Bool(false)),
                ("slterm_ai_hooks_grok", Value::Bool(true)),
            ],
        )
        .unwrap();
        save_settings_blocking_at(&path, &[("scroll_speed", Value::Number(2.0))]).unwrap();

        let raw = RawSettings::from_json_bytes(&std::fs::read(&path).unwrap());
        let settings = RuntimeSettings::from_raw(&raw);
        assert_eq!(settings.theme, ThemeName::Nord);
        assert_eq!(settings.font_size_px, Some(16.0));
        assert_eq!(settings.scrollback_lines, 50_000);
        assert_eq!(settings.scroll_speed, 2.0);
        assert_eq!(settings.bell, BellModeName::Audible);
        assert!(!settings.restore_session);
        assert!(AgentHook::Grok.enabled(&raw));
    }

    // ---- 读侧三态:缺失/正常/损坏 quarantine+重建 ----

    #[test]
    fn missing_file_reads_defaults_without_corruption_flag() {
        let (_directory, path) = fixture();
        let loaded = load_settings_at(&path).unwrap();
        assert!(!loaded.corrupted);
        assert_eq!(loaded.data.keys().count(), 0);
        assert!(!path.exists(), "读取不得凭空创建文件");
    }

    #[test]
    fn valid_file_reads_without_corruption_flag() {
        let (_directory, path) = fixture();
        save_settings_blocking_at(
            &path,
            &[
                ("theme", Value::String("Nord".into())),
                ("restore_session", Value::Bool(false)),
            ],
        )
        .unwrap();
        let loaded = load_settings_at(&path).unwrap();
        assert!(!loaded.corrupted);
        let settings = RuntimeSettings::from_raw(&loaded.data);
        assert_eq!(settings.theme, ThemeName::Nord);
        assert!(!settings.restore_session);
    }

    #[test]
    fn corrupt_file_is_quarantined_and_rebuilt_from_backup() {
        let (directory, path) = fixture();
        let corrupt = "{ not json";
        write_json(&path, corrupt);
        write_json(
            &backup_path(&path),
            "{\n  \"appearance\": {\n    \"theme\": \"Nord\"\n  }\n}\n",
        );
        let loaded = load_settings_at(&path).unwrap();
        assert!(loaded.corrupted, ".bak 命中必须标记 corrupted");
        assert_eq!(
            RuntimeSettings::from_raw(&loaded.data).theme,
            ThemeName::Nord
        );
        // 损坏原件完整保留在隔离文件里。
        let quarantined = quarantine_files(directory.path());
        assert_eq!(quarantined.len(), 1);
        assert_eq!(std::fs::read_to_string(&quarantined[0]).unwrap(), corrupt);
        // 主文件已从 .bak 重建(非原地覆盖损坏件)。
        let rebuilt = read_tree(&path);
        assert_eq!(
            rebuilt
                .get("appearance")
                .unwrap()
                .get("theme")
                .unwrap()
                .as_str(),
            Some("Nord")
        );
    }

    #[test]
    fn corrupt_file_without_backup_reports_defaults_and_keeps_quarantine() {
        let (directory, path) = fixture();
        let corrupt = "definitely not json {{{";
        write_json(&path, corrupt);
        let loaded = load_settings_at(&path).unwrap();
        assert!(loaded.corrupted);
        assert_eq!(loaded.data.keys().count(), 0, "无 .bak 时回默认");
        let quarantined = quarantine_files(directory.path());
        assert_eq!(quarantined.len(), 1);
        assert_eq!(std::fs::read_to_string(&quarantined[0]).unwrap(), corrupt);
        assert!(!path.exists(), "损坏件已隔离,主路径待下次写入重建");
    }

    #[test]
    fn double_corruption_reports_corruption_and_keeps_both_originals() {
        let (directory, path) = fixture();
        write_json(&path, "not json {{{");
        write_json(&backup_path(&path), "also corrupt ###");
        let loaded = load_settings_at(&path).unwrap();
        assert!(loaded.corrupted);
        assert_eq!(loaded.data.keys().count(), 0);
        let quarantined = quarantine_files(directory.path());
        assert_eq!(quarantined.len(), 1);
        assert_eq!(
            std::fs::read_to_string(&quarantined[0]).unwrap(),
            "not json {{{"
        );
        assert_eq!(
            std::fs::read_to_string(backup_path(&path)).unwrap(),
            "also corrupt ###",
            "不可用 .bak 不删除,留作诊断"
        );
    }

    /// 多代隔离:每次损坏都保留一份诊断件,后一次不得覆盖前一次。
    #[test]
    fn consecutive_corruptions_keep_every_quarantined_generation() {
        let (directory, path) = fixture();
        for corrupt in ["first corruption", "second corruption"] {
            write_json(&path, corrupt);
            let loaded = load_settings_at(&path).unwrap();
            assert!(loaded.corrupted);
        }
        let quarantined = quarantine_files(directory.path());
        assert_eq!(quarantined.len(), 2, "两次损坏必须产生两个隔离件");
        let contents: Vec<String> = quarantined
            .iter()
            .map(|file| std::fs::read_to_string(file).unwrap())
            .collect();
        assert_eq!(contents, ["first corruption", "second corruption"]);
        assert!(!path.exists(), "第二次损坏件同样已隔离");
    }

    /// 同 stamp 冲突时追加序号,不覆盖同代诊断件。
    #[test]
    fn quarantine_at_uses_a_sequence_suffix_for_the_same_stamp() {
        let (directory, path) = fixture();
        write_json(&path, "generation one");
        let first = quarantine_at(&path, 42).unwrap();
        write_json(&path, "generation two");
        let second = quarantine_at(&path, 42).unwrap();
        assert_ne!(first, second);
        assert_eq!(std::fs::read_to_string(&first).unwrap(), "generation one");
        assert_eq!(std::fs::read_to_string(&second).unwrap(), "generation two");
        assert!(
            first
                .file_name()
                .unwrap()
                .to_string_lossy()
                .ends_with("corrupted-42.json")
        );
        assert!(
            second
                .file_name()
                .unwrap()
                .to_string_lossy()
                .ends_with("corrupted-42-1.json")
        );
        assert_eq!(quarantine_files(directory.path()).len(), 2);
    }

    #[test]
    fn parseable_non_object_root_is_treated_as_corrupted_across_generations() {
        let (directory, path) = fixture();
        for corrupt in ["[1, 2, 3]", "[4, 5, 6]"] {
            write_json(&path, corrupt);
            let loaded = load_settings_at(&path).unwrap();
            assert!(loaded.corrupted);
            assert_eq!(loaded.data.keys().count(), 0);
        }
        let quarantined = quarantine_files(directory.path());
        assert_eq!(quarantined.len(), 2, "根非对象也必须多代隔离");
        let contents: Vec<String> = quarantined
            .iter()
            .map(|file| std::fs::read_to_string(file).unwrap())
            .collect();
        assert_eq!(contents, ["[1, 2, 3]", "[4, 5, 6]"]);
    }

    #[test]
    fn read_io_errors_are_surfaced_instead_of_defaulting() {
        let (directory, path) = fixture();
        std::fs::create_dir(&path).unwrap();
        assert!(load_settings_at(&path).is_err());
        // 写通道同样拒绝:读失败不得吞成空树覆盖。
        assert!(
            save_settings_blocking_at(&path, &[("theme", Value::String("Nord".into()))]).is_err()
        );
        assert!(directory.path().join("settings.json").is_dir());
    }

    /// OS 独占锁同时拒绝读与写，且不得覆盖原文件。
    #[test]
    fn exclusive_os_lock_surfaces_read_and_write_failures_without_modification() {
        use std::os::windows::fs::OpenOptionsExt as _;

        let (_directory, path) = fixture();
        write_json(&path, r#"{"appearance":{"theme":"Nord"}}"#);
        let before = std::fs::read(&path).unwrap();
        let locked = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        assert!(load_settings_at(&path).is_err(), "独占锁下读取必须显式失败");
        assert!(
            save_settings_blocking_at(&path, &[("theme", Value::String("Linear".into()))]).is_err(),
            "独占锁下写入必须显式失败"
        );
        drop(locked);
        assert_eq!(std::fs::read(&path).unwrap(), before, "失败不得改写原文件");
    }

    // ---- 零迁移断言 ----

    #[test]
    fn legacy_portable_settings_are_neither_read_nor_written() {
        let (_data_dir, data_path) = fixture();
        let legacy_dir = tempfile::tempdir().unwrap();
        let legacy_path = legacy_dir.path().join("settings.json");
        let legacy = "{\n  \"appearance\": {\n    \"theme\": \"Nord\"\n  }\n}\n";
        write_json(&legacy_path, legacy);

        // 数据目录缺失时不得回退读取旧 exe 同级便携文件。
        let loaded = load_settings_at(&data_path).unwrap();
        assert!(!loaded.corrupted);
        assert_eq!(
            RuntimeSettings::from_raw(&loaded.data).theme,
            ThemeName::Linear,
            "旧便携文件不得影响新版读取"
        );

        // 新版写入只落数据目录,旧文件字节不变。
        save_settings_blocking_at(&data_path, &[("font_size", Value::Number(16.0))]).unwrap();
        assert_eq!(std::fs::read_to_string(&legacy_path).unwrap(), legacy);
        assert_eq!(
            read_tree(&data_path)
                .get("appearance")
                .unwrap()
                .get("font_size")
                .unwrap()
                .as_f64(),
            Some(16.0)
        );

        // 旧文件损坏与否也不改变新版读写行为。
        write_json(&legacy_path, "{ corrupt legacy");
        let reloaded = load_settings_at(&data_path).unwrap();
        assert!(!reloaded.corrupted);
        assert_eq!(
            RuntimeSettings::from_raw(&reloaded.data).theme,
            ThemeName::Linear
        );
        assert!(quarantine_files(legacy_dir.path()).is_empty());
    }
}
