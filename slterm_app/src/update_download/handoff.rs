//! 两阶段安装 handoff 与 restore ticket。
//!
//! 事务目录里的文件是持久证据,崩溃后状态可重建:
//! ```text
//! 下载完成 ⇒ plan.json + ready.json(helper 就绪)
//! 用户授权 ⇒ commit.json(唯一安装权威)
//! 放弃/失败 ⇒ cancel.json + 终止 helper
//! ```
//! helper 没有 commit.json 就没有安装权威;未 commit 即 Drop 的
//! [`PreparedUpdate`] 自动写 cancel.json 并终止自己的 helper。
//!
//! 启动恢复:安装成功或回滚后原版本匹配时,helper 直接重启新版本;
//! 工作区由启动链从当前 `workspace.db` 恢复,不再保存旧 session 快照。
//! 崩溃遗留的未 commit 事务(孤儿 plan / ready 无 commit)按 cancel 安全
//! 默认收尾——绝不因为「文件存在」就授权安装。
//!
//! **消费面。** 启动链只消费安装事务守卫；prepare/commit/schedule 由更新域
//! 的协调器装配。仅测试消费的机器可验 API 由整模块 dead_code 豁免兜住。
#![allow(dead_code)]

use std::io::{self, ErrorKind, Read as _};
use std::path::{Path, PathBuf};
use std::process::Child;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::platform::update_installation::{canonical, current_process_created};
use crate::update_check::UpdateAsset;

/// 事务 schema;与 `handoff.ps1` 内联校验值一致。
const PLAN_SCHEMA: u32 = 1;
/// helper 从启动到 ready 的等待预算(契约值照抄上游 Windows 分支)。
const PREPARE_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Serialize, Deserialize)]
struct Participant {
    pid: u32,
    /// 原生创建时间(FILETIME 十进制);PID 回收后必然不同。
    created: String,
}

/// 事务计划:helper 与恢复链共同读取的唯一持久事实。
#[derive(Serialize, Deserialize)]
struct Plan {
    schema: u32,
    asset: UpdateAsset,
    transaction: String,
    executable: PathBuf,
    installation: PathBuf,
    config_directory: PathBuf,
    local_directory: PathBuf,
    installer: PathBuf,
    sha256: String,
    bytes: u64,
    version: String,
    original_version: String,
    guard_path: PathBuf,
    participants: Vec<Participant>,
}

/// helper 抽象:生产 = PowerShell 子进程;测试 = 脚本化替身(可断言
/// 就绪/终止/commit 授权时序)。
pub(crate) trait HelperProcess: Send {
    /// `true` = 仍在运行;`false` = 已退出(可能已失败)。
    fn running(&mut self) -> Result<bool, String>;
    /// 终止本进程自己的 helper;幂等。
    fn terminate(&mut self);
}

struct ChildHelper(Child);

impl HelperProcess for ChildHelper {
    fn running(&mut self) -> Result<bool, String> {
        Ok(self
            .0
            .try_wait()
            .map_err(|error| error.to_string())?
            .is_none())
    }

    fn terminate(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// 事务路径注入:生产取当前进程/数据目录;测试用 tempdir 全隔离。
#[derive(Clone, Debug)]
pub(crate) struct PreparePaths {
    pub(crate) root: PathBuf,
    pub(crate) executable: PathBuf,
    pub(crate) installation: PathBuf,
    pub(crate) config_directory: PathBuf,
}

impl PreparePaths {
    fn current() -> Result<Self, String> {
        let executable = canonical(
            &std::env::current_exe().map_err(|error| format!("缺少当前可执行文件:{error}"))?,
        )
        .map_err(|error| error.to_string())?;
        let installation =
            crate::platform::update_installation::installation_directory(&executable)?;
        let root = crate::platform::dirs::local_dir().to_owned();
        let config_directory = canonical(crate::platform::dirs::config_dir())
            .map_err(|error| format!("无法解析配置目录:{error}"))?;
        Ok(Self {
            root,
            executable,
            installation,
            config_directory,
        })
    }
}

pub(crate) struct PreparedUpdate {
    directory: PathBuf,
    transaction: String,
    helper: Box<dyn HelperProcess>,
    committed: bool,
}

impl PreparedUpdate {
    /// 原子写 commit.json —— 唯一授权动作。工作区快照先落盘,helper 再
    /// 等本进程退出后覆盖安装；工作区由新版本从当前工作区库自行恢复。
    pub(crate) fn commit(&mut self) -> Result<(), String> {
        if !self.helper.running()? {
            return Err("更新 helper 在 commit 前已退出".into());
        }
        let commit = serde_json::to_vec(&serde_json::json!({ "transaction": self.transaction }))
            .map_err(|error| error.to_string())?;
        crate::atomic_file::write(&self.directory.join("commit.json"), &commit)
            .map_err(|error| format!("无法提交更新授权:{error}"))?;
        self.committed = true;
        Ok(())
    }
}

impl Drop for PreparedUpdate {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        let _ = crate::atomic_file::write(&self.directory.join("cancel.json"), b"{}");
        // 这是本进程自己未 commit 的 helper;它没有安装权威。
        self.helper.terminate();
    }
}

/// 生产入口:安装目录写探测 + helper 启动 + ready 等待全程在后台线程。
pub(crate) fn prepare(asset: &UpdateAsset) -> Result<PreparedUpdate, String> {
    prepare_at_paths(asset, PreparePaths::current()?)
}

fn prepare_at_paths(asset: &UpdateAsset, paths: PreparePaths) -> Result<PreparedUpdate, String> {
    prepare_with(asset, paths, |directory, plan| {
        crate::platform::update_installation::spawn_prepared_helper(directory, plan)
            .map(|child| Box::new(ChildHelper(child)) as Box<dyn HelperProcess>)
    })
}

fn require_unicode_path(path: &Path, label: &str) -> Result<(), String> {
    if path.to_str().is_some() {
        Ok(())
    } else {
        Err(format!("{label}路径不是有效 Unicode"))
    }
}

/// 文件态机主体;`spawn` 是唯一平台/测试注入点。
pub(crate) fn prepare_with(
    asset: &UpdateAsset,
    paths: PreparePaths,
    spawn: impl FnOnce(&Path, &Path) -> Result<Box<dyn HelperProcess>, String>,
) -> Result<PreparedUpdate, String> {
    validate_installable_asset(asset)?;
    require_unicode_path(&paths.root, "本地数据根")?;
    require_unicode_path(&paths.executable, "可执行文件")?;
    require_unicode_path(&paths.installation, "安装目录")?;
    require_unicode_path(&paths.config_directory, "配置目录")?;
    let installer = super::ready_path_at(&paths.root, asset)?;
    require_unicode_path(&installer, "安装包")?;
    let executable = canonical(&paths.executable).map_err(|error| error.to_string())?;
    let installation = canonical(&paths.installation).map_err(|error| error.to_string())?;
    let transaction = format!(
        "{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    );
    let directory = paths.root.join("updates/handoffs").join(&transaction);
    std::fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
    // 在所有窗口仍可用时探测安装目录可写性;不可写则立即失败,不进入
    // helper 等待。
    let probe = installation.join(format!(".slterm-update-{transaction}"));
    let probe_file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .map_err(|error| format!("安装目录不可写:{error}"))?;
    drop(probe_file);
    std::fs::remove_file(&probe).map_err(|error| error.to_string())?;

    let created = current_process_created().map_err(|error| error.to_string())?;
    let base = crate::platform::update_installation::guard_base(&executable);
    let plan = Plan {
        schema: PLAN_SCHEMA,
        asset: asset.clone(),
        transaction: transaction.clone(),
        installation,
        executable,
        config_directory: canonical(&paths.config_directory).map_err(|error| error.to_string())?,
        local_directory: canonical(&paths.root).map_err(|error| error.to_string())?,
        installer: canonical(&installer).map_err(|error| error.to_string())?,
        sha256: asset
            .digest
            .clone()
            .ok_or_else(|| "安装包缺少 SHA-256".to_owned())?,
        bytes: std::fs::metadata(installer)
            .map_err(|error| error.to_string())?
            .len(),
        version: asset.version.clone(),
        original_version: env!("CARGO_PKG_VERSION").into(),
        guard_path: base.with_extension("slterm-lock"),
        participants: vec![Participant {
            pid: std::process::id(),
            created: created.to_string(),
        }],
    };
    let plan_path = directory.join("plan.json");
    crate::atomic_file::write(
        &plan_path,
        &serde_json::to_vec(&plan).map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())?;
    crate::atomic_file::write(
        &paths.root.join("updates/last-handoff.json"),
        &serde_json::to_vec(&plan_path).map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())?;

    let helper = match spawn(&directory, &plan_path) {
        Ok(helper) => helper,
        Err(error) => {
            let _ = crate::atomic_file::write(&directory.join("cancel.json"), b"{}");
            return Err(error);
        }
    };
    let mut prepared = PreparedUpdate {
        directory: directory.clone(),
        transaction: transaction.clone(),
        helper,
        committed: false,
    };
    let deadline = Instant::now() + PREPARE_TIMEOUT;
    loop {
        if !prepared.helper.running()? {
            let result = read_json::<serde_json::Value>(&directory.join("result.json"))
                .and_then(|result| result["error"].as_str().map(str::to_owned));
            return Err(result.unwrap_or_else(|| "更新 helper 未能准备安装".into()));
        }
        if let Some(ready) = read_json::<serde_json::Value>(&directory.join("ready.json"))
            && ready["transaction"] == prepared.transaction
        {
            return Ok(prepared);
        }
        if Instant::now() >= deadline {
            return Err("更新 helper 未在时限内就绪".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    let file = std::fs::File::open(path).ok()?;
    if file.metadata().ok()?.len() > 16 * 1024 * 1024 {
        return None;
    }
    serde_json::from_reader(file.take(16 * 1024 * 1024)).ok()
}

/// 事务目录的文件态(纯函数;崩溃后状态重建与孤儿清理共用)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TransactionState {
    /// 没有 plan.json。
    Missing,
    /// 只有 plan(helper 未就绪):安全默认按 cancel 处理。
    Orphan,
    /// plan + ready,尚无 commit/cancel/result:未授权安装。
    Prepared,
    /// commit.json 已写 = 安装权威已授予。
    Committed,
    /// cancel.json 已写。
    Cancelled,
    /// result.json 已写(成功或失败终态)。
    Finished,
}

pub(crate) fn transaction_state(directory: &Path) -> TransactionState {
    if !directory.join("plan.json").is_file() {
        return TransactionState::Missing;
    }
    if directory.join("result.json").is_file() {
        return TransactionState::Finished;
    }
    if directory.join("cancel.json").is_file() {
        return TransactionState::Cancelled;
    }
    if directory.join("commit.json").is_file() {
        return TransactionState::Committed;
    }
    if directory.join("ready.json").is_file() {
        return TransactionState::Prepared;
    }
    TransactionState::Orphan
}

/// 启动清理:未 commit 的历史事务按 cancel 安全默认收尾。
///
/// 单实例定位下,启动时存在的 plan/ready 必来自已退出的进程;写 cancel
/// 让可能仍在等待的 helper 立刻走回滚路径,而不是等 90 秒超时。
pub(crate) fn recover_stale_handoffs(root: &Path) {
    let directory = root.join("updates/handoffs");
    let Ok(entries) = std::fs::read_dir(&directory) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        if matches!(
            transaction_state(&path),
            TransactionState::Orphan | TransactionState::Prepared
        ) && let Err(error) = crate::atomic_file::write(&path.join("cancel.json"), b"{}")
        {
            log::warn!("update handoff: cannot cancel stale transaction {error}");
        }
    }
}

fn handoffs_root(root: &Path) -> Option<PathBuf> {
    canonical(&root.join("updates/handoffs")).ok()
}

fn last_handoff_path(root: &Path) -> Option<PathBuf> {
    read_json(&root.join("updates/last-handoff.json"))
}

/// 最近一次 handoff 失败(启动 hydrate 的持久证据)。
pub(super) fn failed_update_at(root: &Path, executable: &Path) -> Option<(UpdateAsset, String)> {
    let path = canonical(&last_handoff_path(root)?).ok()?;
    let handoffs = handoffs_root(root)?;
    if !path.starts_with(&handoffs) {
        return None;
    }
    let plan: Plan = read_json(&path)?;
    if canonical(&plan.executable).ok()? != canonical(executable).ok()? {
        return None;
    }
    let result_path = path.parent()?.join("result.json");
    // 下载侧记录比安装结果新 → 用户已重新下载,旧失败不再重提示。
    if super::cache::supersedes(&result_path) {
        return None;
    }
    let result: serde_json::Value = read_json(&result_path)?;
    if result["success"] != false || result["transaction"] != plan.transaction {
        return None;
    }
    super::validate_asset(&plan.asset).ok()?;
    Some((plan.asset, result["error"].as_str()?.to_owned()))
}

pub(super) fn failure_unseen(root: &Path, executable: Option<&Path>, prompt_state: &Path) -> bool {
    let Some(executable) = executable else {
        return false;
    };
    if failed_update_at(root, executable).is_none() {
        return false;
    }
    let Some(directory) =
        last_handoff_path(root).and_then(|path| path.parent().map(Path::to_owned))
    else {
        return false;
    };
    let failure = std::fs::metadata(directory.join("result.json"))
        .and_then(|file| file.modified())
        .ok();
    let prompted = std::fs::metadata(prompt_state)
        .and_then(|file| file.modified())
        .ok();
    match (failure, prompted) {
        (Some(failure), Some(prompted)) => failure > prompted,
        (Some(_), None) => true,
        _ => false,
    }
}

const INSTALL_CONFIRMED_FILE: &str = "updates/install-next.json";
const INSTALL_PENDING_FILE: &str = "updates/install-pending.json";

/// 更新安装的关闭守卫：待定预约先落盘，关闭未完成时由 Drop 撤销。
///
/// 只有统一关闭的最终状态提交完成（[`Self::install_scheduled`]）才把
/// 待定文件原子提升为可执行的确认预约；关闭被取消、失败、知情放弃或
/// 进程中断时确认文件不存在，下次启动不安装。
pub(crate) struct UpdateInstallGuard {
    root: PathBuf,
    asset: UpdateAsset,
    armed: bool,
}

impl UpdateInstallGuard {
    /// 排定下次启动安装并持有守卫；预约失败不产生守卫。
    pub(crate) fn arm(root: &Path, asset: &UpdateAsset) -> Result<Self, String> {
        let data = armed_asset_bytes(asset)?;
        let pending = root.join(INSTALL_PENDING_FILE);
        let confirmed = root.join(INSTALL_CONFIRMED_FILE);
        // 先落新待定预约，再撤销旧确认：写失败不破坏既有终态，失败清理不残留新预约。
        crate::atomic_file::write(&pending, &data).map_err(|error| error.to_string())?;
        match std::fs::remove_file(&confirmed) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => {
                let _ = std::fs::remove_file(&pending);
                return Err(format!("撤销旧更新预约失败: {error}"));
            }
        }
        Ok(Self {
            root: root.to_owned(),
            asset: asset.clone(),
            armed: true,
        })
    }

    /// 测试专用：只写待定预约，绕过分发形态与安装包就绪检查；
    /// 生产预约必须经 [`Self::arm`]。
    #[cfg(test)]
    pub(crate) fn arm_for_test(root: &Path, asset: &UpdateAsset) -> Result<Self, String> {
        let data = serde_json::to_vec(asset).map_err(|error| error.to_string())?;
        crate::atomic_file::write(&root.join(INSTALL_PENDING_FILE), &data)
            .map_err(|error| error.to_string())?;
        Ok(Self {
            root: root.to_owned(),
            asset: asset.clone(),
            armed: true,
        })
    }

    /// 统一关闭完成（最终状态提交成功）：待定预约原子提升为确认预约。
    ///
    /// 提升失败必须可见：撤销待定文件、清除任何残留确认文件并写入安装
    /// 失败证据，供下次启动展示；绝不留下降级或半态授权。
    pub(crate) fn install_scheduled(mut self) -> Result<(), String> {
        let pending = self.root.join(INSTALL_PENDING_FILE);
        let confirmed = self.root.join(INSTALL_CONFIRMED_FILE);
        match crate::atomic_file::replace(&pending, &confirmed) {
            Ok(()) => {
                self.armed = false;
                Ok(())
            }
            Err(error) => {
                let _ = std::fs::remove_file(&confirmed);
                let message = format!("确认更新安装预约失败:{error}");
                let _ = super::cache::record_installation_failure(
                    &self.root,
                    &self.asset,
                    message.clone(),
                );
                Err(message)
            }
        }
    }
}

impl Drop for UpdateInstallGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        match std::fs::remove_file(self.root.join(INSTALL_PENDING_FILE)) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => log::warn!("撤销待定更新安装预约失败: {error}"),
        }
    }
}

/// 下载发现与计划安装共用的可安装资产闸门：分发形态、提权隔离、
/// 资产四重合同与版本策略（不降级、不早于首个 Inno 安装基）单点校验。
fn validate_installable_asset(asset: &UpdateAsset) -> Result<(), String> {
    crate::platform::distribution::require_direct_update()?;
    if crate::platform::elevation::requires_isolation() {
        return Err("请在普通权限的 slTerminal 窗口中安装更新,避免提权会话混用".into());
    }
    super::validate_asset(asset)?;
    crate::update_check::ensure_installable_version(&asset.version)
}

fn armed_asset_bytes(asset: &UpdateAsset) -> Result<Vec<u8>, String> {
    validate_installable_asset(asset)?;
    if !matches!(super::status(asset), super::DownloadStatus::Ready { .. }) {
        return Err("安装包尚未就绪,无法预约安装".to_owned());
    }
    serde_json::to_vec(asset).map_err(|error| error.to_string())
}

/// 测试专用低层确认写入；生产预约必须经 [`UpdateInstallGuard`]。
#[cfg(test)]
fn schedule_at(root: &Path, asset: &UpdateAsset) -> Result<(), String> {
    let data = armed_asset_bytes(asset)?;
    crate::atomic_file::write(&root.join(INSTALL_CONFIRMED_FILE), &data)
        .map_err(|error| error.to_string())
}

/// 启动早期执行预约安装。成功 = 调用方必须真退出(helper 等待本进程
/// 退出后覆盖安装);失败解除预约并恢复普通启动。
///
/// 待定预约清理先于路径解析：即使 PreparePaths 失败也绝不留下待定文件。
pub(crate) fn apply_scheduled() -> bool {
    apply_scheduled_with(crate::platform::dirs::local_dir(), PreparePaths::current)
}

fn apply_scheduled_with(
    local_root: &Path,
    paths: impl FnOnce() -> Result<PreparePaths, String>,
) -> bool {
    clear_pending_at(local_root);
    let Ok(paths) = paths() else {
        return false;
    };
    apply_scheduled_at(&paths)
}

pub(crate) fn apply_scheduled_at(paths: &PreparePaths) -> bool {
    apply_scheduled_at_with_distribution(paths, crate::platform::distribution::current())
}

fn apply_scheduled_at_with_distribution(
    paths: &PreparePaths,
    distribution: crate::platform::distribution::Distribution,
) -> bool {
    clear_pending_at(&paths.root);
    let path = paths.root.join(INSTALL_CONFIRMED_FILE);
    let asset = read_json::<UpdateAsset>(&path);
    // 确认文件无论可安装与否都在读取后立即原子失效，杜绝重复安装授权。
    if path.exists()
        && let Err(error) = crate::atomic_file::write(&path, b"null")
    {
        log::warn!("解除更新安装预约失败: {error}");
        return false;
    }
    let Some(asset) = asset else {
        return false;
    };
    if distribution.externally_managed() {
        return false;
    }
    if let Err(error) = validate_installable_asset(&asset) {
        log::warn!("Scheduled update rejected: {error}");
        return false;
    }
    super::hydrate_at(&paths.root, Some(&paths.executable));
    let result = prepare_at_paths(&asset, paths.clone()).and_then(|mut prepared| prepared.commit());
    match result {
        Ok(()) => true,
        Err(error) => {
            log::warn!("Scheduled update failed; opening the application: {error}");
            let _ = super::cache::record_installation_failure(&paths.root, &asset, error);
            false
        }
    }
}

fn clear_pending_at(root: &Path) {
    if let Err(error) = std::fs::remove_file(root.join(INSTALL_PENDING_FILE))
        && error.kind() != ErrorKind::NotFound
    {
        log::warn!("清理待定更新安装预约失败: {error}");
    }
}

/// 守卫锁:安装器不动旁置锁文件;锁被占用 = 同安装基的更新正在进行。
pub(crate) fn installation_in_progress() -> io::Result<bool> {
    if crate::platform::distribution::current().externally_managed() {
        return Ok(false);
    }
    let executable = canonical(&std::env::current_exe()?)?;
    installation_in_progress_at(&executable)
}

pub(crate) fn installation_in_progress_at(executable: &Path) -> io::Result<bool> {
    let executable = canonical(executable)?;
    Ok(
        crate::atomic_file::try_lifetime_lock(&crate::platform::update_installation::guard_base(
            &executable,
        ))?
        .is_none(),
    )
}

#[cfg(test)]
mod tests;
