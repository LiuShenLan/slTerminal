//! 首实例单实例移交服务组合：凭据、loopback listener、端点发布与统一回收。

use std::io;
use std::path::{Path, PathBuf};

use super::credentials::load_or_create_at;
use super::discovery::{DiscoveryGuard, endpoint_path, publish_at};
use super::server::InstanceServer;
use super::{HandoverFailure, HandoverIntent};
use crate::app_shell::{SltermShellEvent, try_send_handover};
use crate::secrets::{CredentialStore, WindowsCredentialStore};

pub(super) const HANDOVER_REPLY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(4);

/// 已持 OS 单实例锁的首实例服务；显式 shutdown 只能在 GPUI 外执行。
pub(crate) struct SingleInstanceService {
    server: InstanceServer,
    discovery_path: PathBuf,
    record: Option<super::discovery::EndpointRecord>,
    discovery: Option<DiscoveryGuard>,
    closed: bool,
}

impl SingleInstanceService {
    /// 生产入口；调用方必须先取得并持续持有 OS 单实例锁。
    pub(crate) fn start(events: std::sync::mpsc::SyncSender<SltermShellEvent>) -> io::Result<Self> {
        let store = WindowsCredentialStore;
        Self::start_with(events, &store, &endpoint_path(), HANDOVER_REPLY_TIMEOUT)
    }

    #[cfg(test)]
    pub(super) fn start_at(
        events: std::sync::mpsc::SyncSender<SltermShellEvent>,
        store: &dyn CredentialStore,
        discovery_path: &Path,
        reply_timeout: std::time::Duration,
    ) -> io::Result<Self> {
        Self::start_with(events, store, discovery_path, reply_timeout)
    }

    fn start_with(
        events: std::sync::mpsc::SyncSender<SltermShellEvent>,
        store: &dyn CredentialStore,
        discovery_path: &Path,
        reply_timeout: std::time::Duration,
    ) -> io::Result<Self> {
        let local_root = discovery_path.parent().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "单实例端点路径缺少数据根")
        })?;
        let credential = load_or_create_at(local_root, store)?;
        let server = InstanceServer::start(credential, move |intent: HandoverIntent| {
            let receipt = try_send_handover(&events, intent)?;
            match receipt.recv_timeout(reply_timeout) {
                Ok(result) => result,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err(HandoverFailure::NotReady),
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    Err(HandoverFailure::Closing)
                }
            }
        })?;
        let record = server.endpoint_record(std::process::id())?;
        Ok(Self {
            server,
            discovery_path: discovery_path.to_owned(),
            record: Some(record),
            discovery: None,
            closed: false,
        })
    }

    /// 窗口可服务后才发布端点记录；失败立即关闭监听，且不允许重发到死端点。
    pub(crate) fn publish_discovery(&mut self) -> io::Result<()> {
        if self.discovery.is_some() {
            return Ok(());
        }
        if self.closed {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "单实例服务已关闭，不能发布端点记录",
            ));
        }
        let record = self
            .record
            .take()
            .expect("未开放的单实例服务必须保留本次端点记录");
        let discovery = match publish_at(&self.discovery_path, record) {
            Ok(discovery) => discovery,
            Err(publish_error) => {
                self.closed = true;
                let server_cleanup = self.server.shutdown();
                return Err(combine_publish_failure(publish_error, server_cleanup));
            }
        };
        self.discovery = Some(discovery);
        Ok(())
    }

    /// 两个关闭动作都必定尝试；未发布记录时只关闭监听，重复调用保持幂等。
    pub(crate) fn shutdown(&mut self) -> io::Result<()> {
        self.closed = true;
        let server_result = self.server.shutdown();
        let discovery_result = match self.discovery.as_mut() {
            Some(discovery) => discovery.revoke(),
            None => Ok(()),
        };
        server_result.and(discovery_result)
    }
}

impl Drop for SingleInstanceService {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

fn combine_publish_failure(publish_error: io::Error, server_cleanup: io::Result<()>) -> io::Error {
    let mut message = publish_error.to_string();
    if let Err(error) = server_cleanup {
        message.push_str(&format!("; 单实例服务回收失败: {error}"));
    }
    io::Error::new(publish_error.kind(), message)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::io;
    use std::path::Path;
    use std::sync::Mutex;
    use std::sync::mpsc;
    use std::time::Duration;

    use super::super::client::HandoverError;
    use super::SingleInstanceService;
    use crate::app_shell::SltermShellEvent;
    use crate::secrets::{CredentialStore, SecretBytes};
    use crate::single_instance::{HandoverFailure, HandoverIntent};

    #[derive(Default)]
    struct MemoryStore {
        entries: Mutex<HashMap<String, Vec<u8>>>,
    }

    impl CredentialStore for MemoryStore {
        fn load(&self, target: &str) -> io::Result<Option<SecretBytes>> {
            Ok(self
                .entries
                .lock()
                .unwrap()
                .get(target)
                .cloned()
                .map(SecretBytes::new))
        }

        fn store(&self, target: &str, secret: &[u8]) -> io::Result<()> {
            self.entries
                .lock()
                .unwrap()
                .insert(target.to_owned(), secret.to_vec());
            Ok(())
        }

        fn delete(&self, target: &str) -> io::Result<()> {
            self.entries.lock().unwrap().remove(target);
            Ok(())
        }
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
            Duration::from_secs(4),
        )
        .unwrap();
        service.publish_discovery().unwrap();
        (service, receiver)
    }

    #[test]
    fn publish_and_shutdown_release_endpoint_record() {
        let temp = tempfile::tempdir().unwrap();
        let store = MemoryStore::default();
        let (mut service, _rx) = start_service(temp.path(), &store);
        let path = temp.path().join("endpoint.json");
        assert!(path.exists(), "开放后必须发布端点记录");
        service.shutdown().unwrap();
        assert!(!path.exists(), "关闭后必须撤销端点记录");
        service.shutdown().unwrap();
    }

    #[test]
    fn published_endpoint_accepts_handover_and_forwards_intent() {
        let temp = tempfile::tempdir().unwrap();
        let store = MemoryStore::default();
        let (mut service, receiver) = start_service(temp.path(), &store);
        let reply = std::thread::spawn(move || {
            let SltermShellEvent::Handover { intent, completion } =
                receiver.recv_timeout(Duration::from_secs(4)).unwrap()
            else {
                panic!("单实例服务只能投递 Handover");
            };
            assert_eq!(intent, HandoverIntent::Focus);
            completion.try_send(Ok(())).unwrap();
        });
        let record = super::super::discovery::read_at(&temp.path().join("endpoint.json")).unwrap();
        let credential =
            super::super::credentials::load_credential_at(temp.path(), &store).unwrap();
        super::super::client::handover(&record, credential, HandoverIntent::Focus).unwrap();
        reply.join().unwrap();
        service.shutdown().unwrap();
    }

    #[test]
    fn rejected_handover_surfaces_as_client_rejected() {
        let temp = tempfile::tempdir().unwrap();
        let store = MemoryStore::default();
        let (mut service, receiver) = start_service(temp.path(), &store);
        let reply = std::thread::spawn(move || {
            let SltermShellEvent::Handover { completion, .. } =
                receiver.recv_timeout(Duration::from_secs(4)).unwrap()
            else {
                panic!("单实例服务只能投递 Handover");
            };
            completion.try_send(Err(HandoverFailure::Closing)).unwrap();
        });
        let record = super::super::discovery::read_at(&temp.path().join("endpoint.json")).unwrap();
        let credential =
            super::super::credentials::load_credential_at(temp.path(), &store).unwrap();
        let error =
            super::super::client::handover(&record, credential, HandoverIntent::Focus).unwrap_err();
        assert!(matches!(error, HandoverError::Rejected));
        reply.join().unwrap();
        service.shutdown().unwrap();
    }

    #[test]
    fn missing_event_consumer_maps_to_rejected() {
        let temp = tempfile::tempdir().unwrap();
        let store = MemoryStore::default();
        let (mut service, receiver) = start_service(temp.path(), &store);
        drop(receiver);
        let record = super::super::discovery::read_at(&temp.path().join("endpoint.json")).unwrap();
        let credential =
            super::super::credentials::load_credential_at(temp.path(), &store).unwrap();
        let error =
            super::super::client::handover(&record, credential, HandoverIntent::Focus).unwrap_err();
        assert!(matches!(error, HandoverError::Rejected));
        service.shutdown().unwrap();
    }
}
