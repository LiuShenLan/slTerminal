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
use crate::update_download::{DownloadContext, begin, begin_download_session, run_in, status};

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

/// 锚：更新安装只在统一关闭完成后保留预约；取消或失败撤销预约。
#[test]
fn update_install_uses_close_guard() {
    let root = tempfile::tempdir().unwrap();
    let body = b"MZclose guard fixture";
    let asset = installer_asset(body);
    stage_ready_package(root.path(), &asset, body);
    let pending_path = root.path().join("updates/install-pending.json");
    let confirmed_path = root.path().join("updates/install-next.json");

    // 关闭未完成（守卫提前释放）：待定预约必须删除，确认预约不得出现。
    {
        let _guard = UpdateInstallGuard::arm(root.path(), &asset).unwrap();
        let armed: UpdateAsset =
            serde_json::from_slice(&std::fs::read(&pending_path).unwrap()).unwrap();
        assert_eq!(armed, asset);
        assert!(
            !confirmed_path.exists(),
            "最终提交前不得出现可执行的安装预约"
        );
    }
    assert!(!pending_path.exists(), "取消或失败的关闭必须撤销待定预约");
    assert!(!confirmed_path.exists(), "取消或失败的关闭不得保留安装意图");

    // 关闭完成：待定预约原子提升为确认预约，删除待定文件。
    let guard = UpdateInstallGuard::arm(root.path(), &asset).unwrap();
    guard.install_scheduled().unwrap();
    let armed: UpdateAsset =
        serde_json::from_slice(&std::fs::read(&confirmed_path).unwrap()).unwrap();
    assert_eq!(armed, asset);
    assert!(!pending_path.exists(), "确认后不得留下待定副本");
}

/// 崩溃或中断留下的待定预约不是安装授权：启动只读确认文件并清理待定项。
#[test]
fn pending_update_reservation_is_not_consumed_at_startup() {
    let root = tempfile::tempdir().unwrap();
    let body = b"MZpending reservation fixture";
    let asset = installer_asset(body);
    stage_ready_package(root.path(), &asset, body);
    let pending_path = root.path().join("updates/install-pending.json");
    let data = serde_json::to_vec(&asset).unwrap();
    std::fs::write(&pending_path, data).unwrap();

    let paths = PreparePaths {
        root: root.path().to_owned(),
        executable: std::env::current_exe().unwrap(),
        installation: root.path().join("installation"),
        config_directory: root.path().join("config"),
    };
    assert!(!apply_scheduled_at(&paths), "只有确认预约才允许启动安装");
    assert!(!pending_path.exists(), "启动必须清理未确认的待定预约");
    assert!(!root.path().join("updates/install-next.json").exists());
}

#[test]
fn schedule_requires_a_ready_package_and_writes_the_arm_file() {
    let root = tempfile::tempdir().unwrap();
    let body = b"MZschedule fixture";
    let asset = installer_asset(body);
    stage_ready_package(root.path(), &asset, body);

    schedule_at(root.path(), &asset).unwrap();
    let armed: UpdateAsset = serde_json::from_slice(
        &std::fs::read(root.path().join("updates/install-next.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(armed, asset);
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

#[test]
fn installation_guard_lock_reports_an_in_progress_transaction() {
    let root = tempfile::tempdir().unwrap();
    let executable = root.path().join("slterm.exe");
    std::fs::write(&executable, b"MZ").unwrap();
    assert!(!installation_in_progress_at(&executable).unwrap());
    let guard = crate::atomic_file::try_lifetime_lock(
        &crate::platform::update_installation::guard_base(&canonical(&executable).unwrap()),
    )
    .unwrap()
    .expect("guard lock");
    assert!(installation_in_progress_at(&executable).unwrap());
    drop(guard);
    assert!(!installation_in_progress_at(&executable).unwrap());
}

/// 集成锚：退出后中断与重开对账——未 commit 按 cancel 收尾，已 commit
/// 等待 helper 结果；工作区不依赖旧 session 快照。
#[test]
fn integration_update() {
    let root = tempfile::tempdir().unwrap();
    let body = b"MZintegration update fixture";
    let asset = installer_asset(body);
    stage_ready_package(root.path(), &asset, body);
    let (paths, _) = fixture_paths(root.path());

    // A. plan/ready 后中断（未 commit）：重开按 cancel 收尾，不安装。
    {
        let prepared = prepare_with(&asset, paths.clone(), spawn_fake_helper).unwrap();
        assert_eq!(
            transaction_state(&prepared.directory),
            TransactionState::Prepared
        );
    }
    let cancelled = last_handoff_path(root.path()).expect("handoff 目录必须登记");
    let cancelled = cancelled.parent().unwrap().to_owned();
    assert_eq!(transaction_state(&cancelled), TransactionState::Cancelled);

    // B. commit 后中断：helper 结果落定后为 Finished，重开不得重复安装。
    let mut prepared = prepare_with(&asset, paths.clone(), spawn_fake_helper).unwrap();
    let directory = prepared.directory.clone();
    prepared.commit().expect("commit 授予安装权限");
    wait_for(&directory.join("result.json"));
    assert_eq!(transaction_state(&directory), TransactionState::Finished);
    let result: serde_json::Value = read_json(&directory.join("result.json")).unwrap();
    assert_eq!(result["success"], true);
    assert_eq!(result["version"], "1.6.0");
}

/// 假 release 服务器全链:检查 → 资产选择 → 流式下载校验 → handoff 事务。
#[test]
fn fake_release_server_full_chain_rehearsal_is_green() {
    use crate::update_proxy::test_support::{Server, response};

    let body = b"MZfull-chain rehearsal installer";
    let asset = installer_asset(body);
    let release = json!({
        "tag_name": "v1.6.0",
        "body": "",
        "assets": [{
            "name": asset.name,
            "browser_download_url": asset.url,
            "size": body.len(),
            "digest": format!("sha256:{}", asset.digest.clone().unwrap()),
        }],
    });
    let server = Server::start(vec![
        response(
            "200 OK",
            "Content-Type: application/json\r\n",
            &serde_json::to_string(&release).unwrap(),
        ),
        response("200 OK", "", std::str::from_utf8(body).unwrap()),
    ]);

    // 1. 检查(API 请求经夹具代理,URL 用 http 避免本地 TLS)。
    let checked =
        crate::update_check::check_from(&server.agent(&[]), "http://api.update.invalid/latest")
            .expect("fake release check");
    assert!(checked.update_available);
    assert_eq!(checked.latest, "1.6.0");
    let asset = checked.asset.expect("exact x64 installer");

    // 2. 下载 + 四重校验(origin 指向同一夹具,直连)。
    let root = tempfile::tempdir().unwrap();
    crate::update_download::reset_session();
    let job = begin(&asset).unwrap().expect("download session");
    run_in(
        job,
        &DownloadContext {
            root: root.path().to_owned(),
            origin: Some(format!("http://{}", server.address)),
        },
    );
    match status(&asset) {
        crate::update_download::DownloadStatus::Ready { path, bytes } => {
            assert_eq!(bytes, body.len() as u64);
            assert_eq!(std::fs::read(path).unwrap(), body);
        }
        other => panic!("download must be ready, got {other:?}"),
    }

    // 3. handoff:plan → ready → commit;helper 写成功结果。
    let (paths, _) = fixture_paths(root.path());
    let mut prepared = prepare_with(&asset, paths, spawn_fake_helper).expect("handoff prepare");
    let directory = prepared.directory.clone();
    assert!(directory.join("plan.json").is_file());
    assert!(directory.join("ready.json").is_file());
    prepared.commit().expect("commit authorizes installation");
    wait_for(&directory.join("result.json"));
    let result: serde_json::Value =
        serde_json::from_slice(&std::fs::read(directory.join("result.json")).unwrap()).unwrap();
    assert_eq!(result["success"], true);
    assert_eq!(result["version"], "1.6.0");

    let requests = server.finish();
    assert_eq!(requests.len(), 2);
    // 经代理的检查请求记录内层路径;直连的下载请求记录完整来源路径。
    assert!(requests[0].contains("/latest"), "{requests:?}");
    assert!(requests[1].contains(&asset.name), "{requests:?}");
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

/// 未确认待定文件清理先于 PreparePaths 解析：路径失败也不残留待定预约。
#[test]
fn pending_reservation_clears_before_prepare_paths_failure() {
    let root = tempfile::tempdir().unwrap();
    let updates = root.path().join("updates");
    std::fs::create_dir_all(&updates).unwrap();
    let pending = updates.join("install-pending.json");
    std::fs::write(&pending, b"{}").unwrap();

    let applied = apply_scheduled_with(root.path(), || Err("injected path failure".into()));

    assert!(!applied);
    assert!(
        !pending.exists(),
        "PreparePaths 失败路径同样必须清理待定预约"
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

/// 提升确认预约失败必须报错、撤销预约并持久记录安装失败证据。
#[test]
fn install_scheduled_failure_releases_reservation_and_records_failure() {
    let root = tempfile::tempdir().unwrap();
    let body = b"MZpromotion failure fixture";
    let asset = installer_asset(body);
    stage_ready_package(root.path(), &asset, body);
    let guard = UpdateInstallGuard::arm(root.path(), &asset).unwrap();
    let pending = root.path().join("updates/install-pending.json");
    let confirmed = root.path().join("updates/install-next.json");
    // 用同名目录阻塞原子替换，注入提升失败。
    std::fs::create_dir_all(&confirmed).unwrap();
    assert!(pending.is_file());

    let error = guard.install_scheduled().unwrap_err();

    assert!(!error.is_empty());
    assert!(!pending.exists(), "提升失败必须解除待定预约");
    assert!(!confirmed.is_file(), "提升失败不得留下确认文件");
    let (loaded_asset, loaded_status) =
        crate::update_download::cache::load_at(root.path()).expect("失败证据必须持久化");
    assert_eq!(loaded_asset, asset);
    assert!(matches!(
        loaded_status,
        crate::update_download::DownloadStatus::InstallFailed(_)
    ));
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
