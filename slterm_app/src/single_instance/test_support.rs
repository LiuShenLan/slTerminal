//! 单实例模块共享测试夹具：内存凭据、端点记录、回环服务与移交回执。

use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::sync::mpsc;
use std::sync::{Mutex, atomic::AtomicUsize, atomic::Ordering};
use std::time::Duration;

use super::HandoverFailure;
use super::discovery::EndpointRecord;
use super::service::SingleInstanceService;
use crate::app_shell::SltermShellEvent;
use crate::secrets::{CredentialStore, SecretBytes};

#[derive(Default)]
pub(super) struct MemoryCredentialStore {
    entries: Mutex<HashMap<String, Vec<u8>>>,
    stores: AtomicUsize,
}

impl MemoryCredentialStore {
    pub(super) fn insert_raw(&self, target: String, value: Vec<u8>) {
        self.entries
            .lock()
            .expect("内存凭据锁")
            .insert(target, value);
    }

    pub(super) fn raw(&self, target: &str) -> Option<Vec<u8>> {
        self.entries
            .lock()
            .expect("内存凭据锁")
            .get(target)
            .cloned()
    }

    pub(super) fn store_count(&self) -> usize {
        self.stores.load(Ordering::SeqCst)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.entries.lock().expect("内存凭据锁").is_empty()
    }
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
        self.stores.fetch_add(1, Ordering::SeqCst);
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

pub(super) fn credential(value: &str) -> SecretBytes {
    SecretBytes::new(value.to_owned().into_bytes())
}

pub(super) fn endpoint_record(endpoint: &str, process_id: u32) -> EndpointRecord {
    EndpointRecord {
        endpoint: endpoint.parse().unwrap(),
        process_id,
    }
}

pub(super) fn start_service(
    root: &Path,
    store: &dyn CredentialStore,
    reply_timeout: Duration,
) -> (SingleInstanceService, mpsc::Receiver<SltermShellEvent>) {
    let (events, receiver) = mpsc::sync_channel(64);
    let mut service =
        SingleInstanceService::start_at(events, store, &root.join("endpoint.json"), reply_timeout)
            .expect("绑定真实 loopback 服务");
    service.publish_discovery().expect("开放真实服务");
    (service, receiver)
}

pub(super) fn reject_next_handover(
    receiver: mpsc::Receiver<SltermShellEvent>,
    timeout: Duration,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let SltermShellEvent::Handover { completion, .. } = receiver.recv_timeout(timeout).unwrap()
        else {
            panic!("服务只能投递 Handover");
        };
        completion
            .try_send(Err(HandoverFailure::Closing))
            .expect("移交回执通道");
    })
}
