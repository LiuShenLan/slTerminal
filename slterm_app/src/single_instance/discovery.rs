//! 单实例端点记录的安全发布、读取与撤销。

use std::fs::File;
use std::io::{self, Read as _};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::atomic_file::{FileIdentity, remove_if_matches, write_current_user};
use crate::platform::dirs;

const ENDPOINT_FILE_BUDGET: usize = 4 * 1024;
const ENDPOINT_FILE_NAME: &str = "instance-endpoint.json";

/// 端点发现记录只含非敏感地址与进程号；不含任何凭据。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EndpointRecord {
    pub endpoint: SocketAddr,
    pub process_id: u32,
}

impl EndpointRecord {
    pub(super) fn validate(&self) -> Result<(), &'static str> {
        if !self.endpoint.ip().is_loopback() || self.endpoint.port() == 0 {
            return Err("单实例端点必须是非零端口的 loopback 地址");
        }
        if self.process_id == 0 {
            return Err("单实例端点进程号必须非零");
        }
        Ok(())
    }
}

pub(super) fn endpoint_path() -> PathBuf {
    dirs::local_dir().join(ENDPOINT_FILE_NAME)
}

pub(super) fn publish_at(path: &Path, record: EndpointRecord) -> io::Result<DiscoveryGuard> {
    record
        .validate()
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    let contents = serde_json::to_vec(&record)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    if contents.len() > ENDPOINT_FILE_BUDGET {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "单实例端点记录超过 4 KiB 预算",
        ));
    }
    let identity = write_current_user(path, &contents)?;
    Ok(DiscoveryGuard {
        path: path.to_owned(),
        contents,
        identity,
        active: true,
    })
}

/// 取得 OS 锁后立即清除上一实例残留的端点记录；不存在视为已清理。
pub(super) fn clear_stale_at(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

pub(super) fn read_at(path: &Path) -> io::Result<EndpointRecord> {
    let file = File::open(path)?;
    let mut contents = Vec::new();
    file.take(ENDPOINT_FILE_BUDGET as u64 + 1)
        .read_to_end(&mut contents)?;
    if contents.len() > ENDPOINT_FILE_BUDGET {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "单实例端点记录超过 4 KiB 预算",
        ));
    }
    let record: EndpointRecord = serde_json::from_slice(&contents)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    record
        .validate()
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    Ok(record)
}

/// 只拥有本次原子发布的文件身份；撤销不会沿路径删除替代记录。
pub(crate) struct DiscoveryGuard {
    path: PathBuf,
    contents: Vec<u8>,
    identity: FileIdentity,
    active: bool,
}

impl DiscoveryGuard {
    /// 显式撤销保留所有错误；调用方可在 shutdown 链中上报。
    pub(crate) fn revoke(&mut self) -> io::Result<()> {
        if !self.active {
            return Ok(());
        }
        remove_if_matches(&self.path, self.identity, &self.contents)?;
        self.active = false;
        Ok(())
    }
}

impl Drop for DiscoveryGuard {
    fn drop(&mut self) {
        let _ = self.revoke();
    }
}

#[cfg(test)]
mod tests {
    use std::fs::OpenOptions;
    use std::io;

    use std::os::windows::fs::OpenOptionsExt as _;

    use super::{EndpointRecord, publish_at, read_at};

    fn record(process_id: u32) -> EndpointRecord {
        EndpointRecord {
            endpoint: "127.0.0.1:4242".parse().unwrap(),
            process_id,
        }
    }

    #[test]
    fn corrupted_unknown_non_loopback_and_oversized_records_fail() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("endpoint.json");
        let mut with_token = serde_json::to_value(record(123)).unwrap();
        with_token["token"] = serde_json::Value::String("sk-test".to_owned());
        let non_loopback = serde_json::to_vec(&EndpointRecord {
            endpoint: "192.168.1.2:4242".parse().unwrap(),
            process_id: 123,
        })
        .unwrap();
        let zero_port = serde_json::to_vec(&EndpointRecord {
            endpoint: "127.0.0.1:0".parse().unwrap(),
            process_id: 123,
        })
        .unwrap();
        for contents in [
            vec![0xff, 0xfe],
            b"not json".to_vec(),
            serde_json::to_vec(&with_token).unwrap(),
            non_loopback,
            zero_port,
            vec![b' '; 4097],
        ] {
            std::fs::write(&path, contents).unwrap();
            let error = read_at(&path).expect_err("非法端点记录必须明确失败");
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        }
    }

    #[test]
    fn old_guard_cannot_revoke_replacement_even_with_identical_contents() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("endpoint.json");
        let expected = record(123);
        let mut old = publish_at(&path, expected.clone()).unwrap();
        let mut replacement = publish_at(&path, expected.clone()).unwrap();

        assert!(old.revoke().is_err(), "旧 guard 必须观察到所有权冲突");
        drop(old);
        assert_eq!(read_at(&path).unwrap(), expected);
        replacement.revoke().unwrap();
    }

    #[test]
    fn failed_replacement_preserves_the_previous_record() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("endpoint.json");
        let previous = record(1);
        let _guard = publish_at(&path, previous.clone()).unwrap();
        let blocker = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();

        assert!(publish_at(&path, record(2)).is_err());
        drop(blocker);
        assert_eq!(read_at(&path).unwrap(), previous);
    }
}
