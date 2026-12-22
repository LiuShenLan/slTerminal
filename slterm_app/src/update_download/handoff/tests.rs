//! handoff 文件态机与假 release 服务器全链演练。
//!
//! 全部用例使用 tempdir 数据根 + 本地回环夹具;不触碰真实用户目录与网络。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::json;
use sha2::{Digest as _, Sha256};

use super::*;
use crate::update_download::{DownloadContext, begin_download_session, run_in, status};

fn installer_asset(body: &[u8]) -> UpdateAsset {
    let name = "slTerminal-v1.6.0-windows-x64-setup.exe";
    UpdateAsset {
        version: "1.6.0".to_owned(),
        url: format!("https://github.com/LiuShenLan/slTerminal/releases/download/v1.6.0/{name}"),
        name: name.to_owned(),
        size: Some(body.len() as u64),
        digest: Some(
            Sha256::digest(body)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect(),
        ),
    }
}

/// 把已验证安装包写进 `<root>/updates`,并以真实下载状态机置 Ready。
fn stage_ready_package(root: &Path, asset: &UpdateAsset, body: &[u8]) {
    crate::update_download::reset_session();
    let directory = root.join("updates");
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(directory.join(&asset.name), body).unwrap();
    let context = DownloadContext {
        root: root.to_owned(),
        origin: None,
    };
    let job = begin_download_session(asset).unwrap();
    run_in(job, &context);
    assert!(
        matches!(
            status(asset),
            crate::update_download::DownloadStatus::Ready { .. }
        ),
        "staged package must be Ready"
    );
}

fn fixture_paths(root: &Path) -> (PreparePaths, PathBuf) {
    let installation = root.join("install");
    let config_directory = root.join("config");
    std::fs::create_dir_all(&installation).unwrap();
    std::fs::create_dir_all(&config_directory).unwrap();
    std::fs::write(installation.join("unins000.exe"), b"MZ").unwrap();
    let executable = std::env::current_exe().unwrap();
    (
        PreparePaths {
            root: root.to_owned(),
            executable: executable.clone(),
            installation,
            config_directory,
        },
        executable,
    )
}

/// 脚本化 helper:写 ready.json 后等 commit/cancel;commit 后写成功结果。
struct FakeHelper {
    alive: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl HelperProcess for FakeHelper {
    fn running(&mut self) -> Result<bool, String> {
        Ok(self.alive.load(Ordering::SeqCst))
    }

    fn terminate(&mut self) {
        self.alive.store(false, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn spawn_fake_helper(directory: &Path, plan_path: &Path) -> Result<Box<dyn HelperProcess>, String> {
    let plan: serde_json::Value =
        serde_json::from_slice(&std::fs::read(plan_path).map_err(|error| error.to_string())?)
            .map_err(|error| error.to_string())?;
    let transaction = plan["transaction"]
        .as_str()
        .ok_or("missing transaction")?
        .to_owned();
    let version = plan["version"]
        .as_str()
        .ok_or("missing version")?
        .to_owned();
    crate::atomic_file::write(
        &directory.join("ready.json"),
        &serde_json::to_vec(&json!({ "transaction": transaction })).unwrap(),
    )
    .map_err(|error| error.to_string())?;

    let alive = Arc::new(AtomicBool::new(true));
    let worker_alive = alive.clone();
    let directory = directory.to_owned();
    let handle = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(5);
        while worker_alive.load(Ordering::SeqCst) && Instant::now() < deadline {
            if directory.join("commit.json").is_file() {
                let result = json!({
                    "transaction": transaction,
                    "success": true,
                    "version": version,
                });
                let _ = crate::atomic_file::write(
                    &directory.join("result.json"),
                    &serde_json::to_vec(&result).unwrap(),
                );
                break;
            }
            if directory.join("cancel.json").is_file() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        worker_alive.store(false, Ordering::SeqCst);
    });
    Ok(Box::new(FakeHelper {
        alive,
        handle: Some(handle),
    }))
}

fn wait_for(path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !path.is_file() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {}",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn handoff_plan_preserves_split_data_roots() {
    let root = tempfile::tempdir().unwrap();
    let body = b"MZhandoff split roots fixture";
    let asset = installer_asset(body);
    stage_ready_package(root.path(), &asset, body);
    let (paths, _) = fixture_paths(root.path());
    let prepared = prepare_with(&asset, paths.clone(), spawn_fake_helper).unwrap();
    let plan: serde_json::Value =
        serde_json::from_slice(&std::fs::read(prepared.directory.join("plan.json")).unwrap())
            .unwrap();

    assert_eq!(
        plan["config_directory"],
        serde_json::to_value(canonical(&paths.config_directory).unwrap()).unwrap()
    );
    assert_eq!(
        plan["local_directory"],
        serde_json::to_value(canonical(&paths.root).unwrap()).unwrap()
    );
    drop(prepared);
}

#[test]
fn helper_launch_reinjects_split_data_roots() {
    let script = include_str!("../handoff.ps1");
    assert!(script.contains("$env:SLTERM_CONFIG_DIR = $plan.config_directory"));
    assert!(script.contains("$env:SLTERM_LOCAL_DIR = $plan.local_directory"));
}

#[test]
fn handoff_file_machine_commits_and_cancels_without_installation_authority() {
    let root = tempfile::tempdir().unwrap();
    let body = b"MZhandoff fixture installer";
    let asset = installer_asset(body);
    stage_ready_package(root.path(), &asset, body);
    let (paths, _) = fixture_paths(root.path());

    // plan → ready → commit。
    let mut prepared = prepare_with(&asset, paths.clone(), spawn_fake_helper).unwrap();
    let directory = prepared.directory.clone();
    assert!(directory.join("plan.json").is_file());
    assert!(directory.join("ready.json").is_file());
    assert!(!directory.join("commit.json").exists());
    assert_eq!(transaction_state(&directory), TransactionState::Prepared);

    prepared.commit().unwrap();
    assert!(directory.join("commit.json").is_file());
    wait_for(&directory.join("result.json"));
    assert_eq!(transaction_state(&directory), TransactionState::Finished);
    drop(prepared);

    // plan → ready → cancel(Drop 未 commit)。
    let mut prepared = prepare_with(&asset, paths, spawn_fake_helper).unwrap();
    let directory = prepared.directory.clone();
    assert!(directory.join("ready.json").is_file());
    prepared.helper.terminate();
    drop(prepared);
    assert!(directory.join("cancel.json").is_file());
    assert!(!directory.join("commit.json").exists());
    assert_eq!(transaction_state(&directory), TransactionState::Cancelled);
}

#[test]
fn orphan_and_prepared_transactions_are_cancelled_on_recovery() {
    let root = tempfile::tempdir().unwrap();
    let handoffs = root.path().join("updates/handoffs");
    let make = |name: &str, files: &[&str]| {
        let directory = handoffs.join(name);
        std::fs::create_dir_all(&directory).unwrap();
        for file in files {
            std::fs::write(directory.join(file), b"{}").unwrap();
        }
        directory
    };
    let orphan = make("orphan", &["plan.json"]);
    let prepared = make("prepared", &["plan.json", "ready.json"]);
    let committed = make("committed", &["plan.json", "ready.json", "commit.json"]);
    let finished = make("finished", &["plan.json", "ready.json", "result.json"]);

    recover_stale_handoffs(root.path());

    assert!(
        orphan.join("cancel.json").is_file(),
        "孤儿 plan 必须按 cancel 收尾"
    );
    assert!(
        prepared.join("cancel.json").is_file(),
        "未 commit 的 ready 事务必须取消"
    );
    assert!(
        !committed.join("cancel.json").exists(),
        "已 commit 的事务有安装权威"
    );
    assert!(!finished.join("cancel.json").exists(), "终态事务不得改写");
    assert_eq!(transaction_state(&orphan), TransactionState::Cancelled);
}

#[test]
fn stale_failure_evidence_is_superseded_by_a_newer_download_record() {
    let root = tempfile::tempdir().unwrap();
    let body = b"MZfailure fixture";
    let asset = installer_asset(body);
    stage_ready_package(root.path(), &asset, body);
    let (paths, executable) = fixture_paths(root.path());
    let mut prepared = prepare_with(&asset, paths, spawn_fake_helper).unwrap();
    let directory = prepared.directory.clone();
    committed_failure(&mut prepared, &directory);

    // result 比 download.json 新 → 失败可见。
    let seen = failed_update_at(root.path(), &executable).expect("failed update");
    assert_eq!(seen.0, asset);
    assert_eq!(seen.1, "setup failed");

    // 「未见过」判定 = result.json mtime 晚于提示状态 mtime。
    let prompt = root.path().join("update_state.json");
    std::fs::write(&prompt, b"{}").unwrap();
    assert!(!super::failure_unseen(
        root.path(),
        Some(&executable),
        &prompt
    ));
    std::thread::sleep(Duration::from_millis(20));
    let transaction = directory.file_name().unwrap().to_str().unwrap().to_owned();
    crate::atomic_file::write(
        &directory.join("result.json"),
        &serde_json::to_vec(&json!({
            "transaction": transaction,
            "success": false,
            "recovered_original": false,
            "error": "setup failed",
        }))
        .unwrap(),
    )
    .unwrap();
    assert!(super::failure_unseen(
        root.path(),
        Some(&executable),
        &prompt
    ));

    // 新下载记录(re-download)比 result 新 → 旧失败不再重提示。
    std::thread::sleep(Duration::from_millis(20));
    stage_ready_package(root.path(), &asset, body);
    assert!(failed_update_at(root.path(), &executable).is_none());
}

/// 走完 commit 授权,再写一份失败 result(模拟 installer 失败)。
fn committed_failure(prepared: &mut PreparedUpdate, directory: &Path) {
    prepared.commit().expect("commit");
    // 先终止脚本化 helper,避免它抢写成功 result(真实 helper 的失败
    // result 由 helper 侧原子写入,这里由用例直接模拟)。
    prepared.helper.terminate();
    let transaction = prepared.transaction.clone();
    let result = json!({
        "transaction": transaction,
        "success": false,
        "recovered_original": false,
        "error": "setup failed",
    });
    crate::atomic_file::write(
        &directory.join("result.json"),
        &serde_json::to_vec(&result).unwrap(),
    )
    .unwrap();
}

fn versioned_asset(version: &str, body: &[u8]) -> UpdateAsset {
    let name = format!("slTerminal-v{version}-windows-x64-setup.exe");
    UpdateAsset {
        version: version.to_owned(),
        url: format!(
            "{}v{version}/{name}",
            crate::update_check::RELEASE_DOWNLOAD_PREFIX
        ),
        name,
        size: Some(body.len() as u64),
        digest: Some(
            Sha256::digest(body)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect(),
        ),
    }
}

/// 发现与计划安装共享版本策略：降级资产在 arm/prepare/启动预约均被拒绝且零持久残留。
#[test]
fn install_planning_paths_reject_downgrade_versions_without_persistent_residue() {
    let root = tempfile::tempdir().unwrap();
    let body = b"MZolder version policy fixture";
    let older = versioned_asset("0.2.0", body);
    stage_ready_package(root.path(), &older, body);
    assert!(matches!(
        status(&older),
        crate::update_download::DownloadStatus::Ready { .. }
    ));
    let (paths, _) = fixture_paths(root.path());
    let pending = root.path().join("updates/install-pending.json");
    let confirmed = root.path().join("updates/install-next.json");

    assert!(
        UpdateInstallGuard::arm(root.path(), &older).is_err(),
        "降级版本不得写出待定预约"
    );
    assert!(!pending.exists());
    assert!(!confirmed.exists());

    assert!(
        prepare_with(&older, paths.clone(), spawn_fake_helper).is_err(),
        "降级版本不得进入 handoff 准备"
    );
    assert!(
        !root.path().join("updates/last-handoff.json").exists(),
        "版本策略拒绝不得留下 handoff 指针"
    );
    assert!(
        !root.path().join("updates/handoffs").exists(),
        "版本策略拒绝不得创建事务目录"
    );

    // 已落盘的旧确认预约在启动时被策略拒绝并立即失效。
    crate::atomic_file::write(&confirmed, &serde_json::to_vec(&older).unwrap()).unwrap();
    assert!(!apply_scheduled_at(&paths));
    assert_eq!(std::fs::read_to_string(&confirmed).unwrap(), "null");
    assert!(
        !root.path().join("updates/handoffs").exists(),
        "策略拒绝不得启动 helper"
    );
}

/// 外部托管渠道早退同样清理待定与确认文件，不让确认授权跨启动滞留。
#[test]
fn externally_managed_startup_clears_pending_and_consumes_confirmed() {
    let root = tempfile::tempdir().unwrap();
    let body = b"MZexternally managed fixture";
    let asset = versioned_asset("1.6.0", body);
    let (paths, _) = fixture_paths(root.path());
    let updates = root.path().join("updates");
    std::fs::create_dir_all(&updates).unwrap();
    let pending = updates.join("install-pending.json");
    let confirmed = updates.join("install-next.json");
    std::fs::write(&pending, b"{}").unwrap();
    crate::atomic_file::write(&confirmed, &serde_json::to_vec(&asset).unwrap()).unwrap();

    let applied = apply_scheduled_at_with_distribution(
        &paths,
        crate::platform::distribution::Distribution::Scoop,
    );

    assert!(!applied);
    assert!(!pending.exists(), "外部托管启动仍必须清理待定预约");
    assert_eq!(
        std::fs::read_to_string(&confirmed).unwrap(),
        "null",
        "外部托管启动必须消费确认文件"
    );
    assert!(!updates.join("handoffs").exists());
}

/// 计划文件是 UTF-8 JSON：非 Unicode 路径必须在任何副作用前明确拒绝。
#[test]
fn handoff_rejects_non_unicode_plan_paths_before_side_effects() {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt as _;

    let path = PathBuf::from(OsString::from_wide(&[0xD800, 0x0061]));
    let error = require_unicode_path(&path, "本地数据根").unwrap_err();
    assert!(error.contains("Unicode"));
    assert!(require_unicode_path(Path::new("C:/slterm"), "本地数据根").is_ok());
}
