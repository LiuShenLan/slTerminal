//! GPUI 前的单实例启动分支：首实例持锁，或第二实例完成有界移交。

use std::io;
use std::path::Path;

use super::{HandoverIntent, client, credentials, discovery};
use crate::platform::instance::{self, InstanceGuard};
use crate::secrets::{CredentialStore, WindowsCredentialStore};

/// 只有取得 OS 锁才返回首实例所有权；移交成功不携带任何窗口创建凭证。
pub(crate) enum InstanceStartup {
    Primary(InstanceGuard),
    HandedOver,
}

/// 生产启动入口；所有发现、凭据读取与阻塞移交均发生在 GPUI 创建前。
pub(crate) fn start_instance(working_directory: Option<&Path>) -> io::Result<InstanceStartup> {
    let store = WindowsCredentialStore;
    start_with(
        instance::acquire,
        &discovery::endpoint_path(),
        crate::platform::dirs::local_dir(),
        working_directory,
        &store,
    )
}

#[cfg(test)]
pub(super) fn start_instance_at(
    marker: &Path,
    discovery_path: &Path,
    local_root: &Path,
    working_directory: Option<&Path>,
    store: &dyn CredentialStore,
) -> io::Result<InstanceStartup> {
    start_with(
        || instance::acquire_at(marker),
        discovery_path,
        local_root,
        working_directory,
        store,
    )
}

fn start_with(
    acquire: impl FnOnce() -> io::Result<Option<InstanceGuard>>,
    discovery_path: &Path,
    local_root: &Path,
    working_directory: Option<&Path>,
    store: &dyn CredentialStore,
) -> io::Result<InstanceStartup> {
    match acquire() {
        Ok(Some(guard)) => {
            discovery::clear_stale_at(discovery_path)?;
            Ok(InstanceStartup::Primary(guard))
        }
        Ok(None) => handover_existing(discovery_path, local_root, working_directory, store),
        Err(error) => Err(error),
    }
}

fn handover_existing(
    discovery_path: &Path,
    local_root: &Path,
    working_directory: Option<&Path>,
    store: &dyn CredentialStore,
) -> io::Result<InstanceStartup> {
    let intent = handover_intent(working_directory)?;
    let record = discovery::read_at(discovery_path)?;
    let credential = credentials::load_credential_at(local_root, store)?;
    client::handover(&record, credential, intent).map_err(io::Error::other)?;
    Ok(InstanceStartup::HandedOver)
}

/// 显式目录只在锁冲突时转为移交意图，不改变首实例的坏目录回退语义。
fn handover_intent(working_directory: Option<&Path>) -> io::Result<HandoverIntent> {
    let Some(path) = working_directory else {
        return Ok(HandoverIntent::Focus);
    };
    if !path.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "移交项目目录必须真实存在且为目录",
        ));
    }
    let path = std::path::absolute(path)?;
    let project_root = path.into_os_string().into_string().map_err(|_| {
        io::Error::new(io::ErrorKind::InvalidData, "移交项目目录必须是有效 Unicode")
    })?;
    Ok(HandoverIntent::OpenProject { project_root })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::io;
    use std::net::TcpListener;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use std::sync::mpsc;
    use std::time::Duration;

    use super::super::credentials::load_or_create_at;
    use super::super::discovery::{publish_at, read_at};
    use super::super::service::SingleInstanceService;
    use super::{InstanceStartup, start_instance_at};
    use crate::app_shell::SltermShellEvent;
    use crate::platform::instance::acquire_at;
    use crate::secrets::{CredentialStore, SecretBytes};
    use crate::single_instance::HandoverIntent;

    const TEST_TIMEOUT: Duration = Duration::from_secs(5);

    #[derive(Default)]
    struct MemoryCredentialStore {
        entries: Mutex<HashMap<String, Vec<u8>>>,
    }

    impl CredentialStore for MemoryCredentialStore {
        fn load(&self, target: &str) -> io::Result<Option<SecretBytes>> {
            Ok(self
                .entries
                .lock()
                .expect("内存凭据锁")
                .get(target)
                .cloned()
                .map(SecretBytes::new))
        }

        fn store(&self, target: &str, secret: &[u8]) -> io::Result<()> {
            self.entries
                .lock()
                .expect("内存凭据锁")
                .insert(target.to_owned(), secret.to_vec());
            Ok(())
        }

        fn delete(&self, target: &str) -> io::Result<()> {
            self.entries.lock().expect("内存凭据锁").remove(target);
            Ok(())
        }
    }

    struct CurrentDirectoryGuard(PathBuf);

    impl Drop for CurrentDirectoryGuard {
        fn drop(&mut self) {
            std::env::set_current_dir(&self.0).expect("恢复测试前当前目录");
        }
    }

    fn enter_current_directory(path: &Path) -> CurrentDirectoryGuard {
        let previous = std::env::current_dir().expect("读取测试前当前目录");
        std::env::set_current_dir(path).expect("进入隔离当前目录");
        CurrentDirectoryGuard(previous)
    }

    fn start_at(
        root: &Path,
        store: &dyn CredentialStore,
        working_directory: Option<&Path>,
    ) -> io::Result<InstanceStartup> {
        start_instance_at(
            &root.join("instance"),
            &root.join("endpoint.json"),
            root,
            working_directory,
            store,
        )
    }

    fn start_service(
        root: &Path,
        store: &dyn CredentialStore,
    ) -> (SingleInstanceService, mpsc::Receiver<SltermShellEvent>) {
        let (events, receiver) = mpsc::sync_channel(64);
        let mut service = SingleInstanceService::start_at(
            events,
            store,
            &root.join("endpoint.json"),
            TEST_TIMEOUT,
        )
        .expect("绑定真实 loopback 服务");
        service.publish_discovery().expect("开放真实服务");
        (service, receiver)
    }

    fn accept_in_background(
        receiver: mpsc::Receiver<SltermShellEvent>,
    ) -> std::thread::JoinHandle<HandoverIntent> {
        std::thread::spawn(move || {
            let SltermShellEvent::Handover { intent, completion } =
                receiver.recv_timeout(TEST_TIMEOUT).unwrap()
            else {
                panic!("服务只能投递 Handover");
            };
            completion.try_send(Ok(())).unwrap();
            intent
        })
    }

    fn expect_error(result: io::Result<InstanceStartup>) -> io::Error {
        match result {
            Err(error) => error,
            Ok(InstanceStartup::Primary(_)) => panic!("失败路径不得返回可创建窗口的 Primary"),
            Ok(InstanceStartup::HandedOver) => panic!("失败路径不得返回 HandedOver"),
        }
    }

    #[test]
    fn primary_does_not_evaluate_invalid_handover_directory() {
        let temp = tempfile::tempdir().unwrap();
        let store = MemoryCredentialStore::default();
        let missing = temp.path().join("missing-project");

        let startup =
            start_at(temp.path(), &store, Some(&missing)).expect("Primary 不得提前校验移交目录");

        assert!(matches!(startup, InstanceStartup::Primary(_)));
        assert!(!temp.path().join("endpoint.json").exists());
        assert!(store.entries.lock().unwrap().is_empty());
    }

    #[test]
    fn lock_conflict_focus_handover_returns_handed_over() {
        let temp = tempfile::tempdir().unwrap();
        let store = MemoryCredentialStore::default();
        let _primary = acquire_at(&temp.path().join("instance"))
            .unwrap()
            .expect("测试首实例必须持锁");
        let (mut service, receiver) = start_service(temp.path(), &store);
        let foreground = accept_in_background(receiver);

        let startup = start_at(temp.path(), &store, None).expect("Focus 移交必须成功");

        assert!(matches!(startup, InstanceStartup::HandedOver));
        assert_eq!(foreground.join().unwrap(), HandoverIntent::Focus);
        service.shutdown().unwrap();
    }

    #[test]
    fn lock_conflict_open_project_handover_returns_handed_over() {
        let temp = tempfile::tempdir().unwrap();
        let store = MemoryCredentialStore::default();
        let _primary = acquire_at(&temp.path().join("instance"))
            .unwrap()
            .expect("测试首实例必须持锁");
        let project = temp.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let (mut service, receiver) = start_service(temp.path(), &store);
        let foreground = accept_in_background(receiver);
        let _cwd = enter_current_directory(temp.path());

        let startup =
            start_at(temp.path(), &store, Some(&project)).expect("OpenProject 移交必须成功");

        assert!(matches!(startup, InstanceStartup::HandedOver));
        let expected = std::path::absolute(&project)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert_eq!(
            foreground.join().unwrap(),
            HandoverIntent::OpenProject {
                project_root: expected
            }
        );
        service.shutdown().unwrap();
    }

    #[test]
    fn lock_conflict_without_discovery_is_an_error() {
        let temp = tempfile::tempdir().unwrap();
        let store = MemoryCredentialStore::default();
        let _primary = acquire_at(&temp.path().join("instance"))
            .unwrap()
            .expect("测试首实例必须持锁");
        load_or_create_at(temp.path(), &store).unwrap();

        let error = expect_error(start_at(temp.path(), &store, None));

        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn lock_conflict_with_invalid_directory_fails_before_network() {
        let temp = tempfile::tempdir().unwrap();
        let store = MemoryCredentialStore::default();
        let _primary = acquire_at(&temp.path().join("instance"))
            .unwrap()
            .expect("测试首实例必须持锁");
        let missing = temp.path().join("missing");
        let error = expect_error(start_at(temp.path(), &store, Some(&missing)));
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn lock_conflict_with_stale_endpoint_is_an_error() {
        let temp = tempfile::tempdir().unwrap();
        let store = MemoryCredentialStore::default();
        let _primary = acquire_at(&temp.path().join("instance"))
            .unwrap()
            .expect("测试首实例必须持锁");
        load_or_create_at(temp.path(), &store).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = listener.local_addr().unwrap();
        let _guard = publish_at(
            &temp.path().join("endpoint.json"),
            super::super::discovery::EndpointRecord {
                endpoint,
                process_id: 1,
            },
        )
        .unwrap();
        drop(listener);

        let error = expect_error(start_at(temp.path(), &store, None));

        assert_eq!(error.kind(), io::ErrorKind::Other);
    }

    #[test]
    fn handover_rejection_surfaces_as_error_without_primary_guard() {
        let temp = tempfile::tempdir().unwrap();
        let store = MemoryCredentialStore::default();
        let _primary = acquire_at(&temp.path().join("instance"))
            .unwrap()
            .expect("测试首实例必须持锁");
        let (mut service, receiver) = start_service(temp.path(), &store);
        let reply = std::thread::spawn(move || {
            let SltermShellEvent::Handover { completion, .. } =
                receiver.recv_timeout(TEST_TIMEOUT).unwrap()
            else {
                panic!("服务只能投递 Handover");
            };
            completion
                .try_send(Err(crate::single_instance::HandoverFailure::Closing))
                .unwrap();
        });
        let error = expect_error(start_at(temp.path(), &store, None));
        assert_eq!(error.kind(), io::ErrorKind::Other);
        reply.join().unwrap();
        service.shutdown().unwrap();
    }

    #[test]
    fn primary_clears_stale_discovery_without_contacting_listener() {
        let temp = tempfile::tempdir().unwrap();
        let store = MemoryCredentialStore::default();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let endpoint = listener.local_addr().unwrap();
        let guard = publish_at(
            &temp.path().join("endpoint.json"),
            super::super::discovery::EndpointRecord {
                endpoint,
                process_id: 1,
            },
        )
        .unwrap();
        std::mem::forget(guard);
        assert!(temp.path().join("endpoint.json").exists());

        let startup = start_at(temp.path(), &store, None).expect("首实例取得锁后必须清理陈旧记录");

        assert!(matches!(startup, InstanceStartup::Primary(_)));
        assert!(
            !temp.path().join("endpoint.json").exists(),
            "陈旧端点记录必须在返回 Primary 前失效"
        );
        assert!(store.entries.lock().unwrap().is_empty());
        match listener.accept() {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            other => panic!("不得向陈旧端点发起连接: {other:?}"),
        }
    }

    #[test]
    fn discovery_record_round_trips_after_service_open() {
        let temp = tempfile::tempdir().unwrap();
        let store = MemoryCredentialStore::default();
        let (mut service, _rx) = start_service(temp.path(), &store);
        let record = read_at(&temp.path().join("endpoint.json")).unwrap();
        assert!(record.endpoint.ip().is_loopback());
        assert!(record.process_id > 0);
        service.shutdown().unwrap();
    }
}
