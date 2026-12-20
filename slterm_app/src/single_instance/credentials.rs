//! 单实例 handover 凭据的目标、生成与只读加载语义。

use std::fmt::Write as _;
use std::io;
use std::path::Path;

use zeroize::Zeroizing;

use crate::platform::dirs;
use crate::secrets::{CredentialStore, SecretBytes};

const RANDOM_BYTES: usize = 32;
const CREDENTIAL_HEX_CHARS: usize = RANDOM_BYTES * 2;

/// 当前本地根下的 handover 凭据目标；路径只以无损散列进入目标。
pub(crate) fn credential_target_at(local_root: &Path) -> String {
    let hash = dirs::stable_path_hash(local_root);
    let mut target = String::from("slterm/instance/handover/");
    for byte in hash {
        write!(&mut target, "{byte:02x}").expect("凭据目标格式化失败");
    }
    target
}

/// 客户端只读加载；不存在返回 `NotFound`，绝不生成或写入。
pub(super) fn load_credential_at(
    local_root: &Path,
    store: &dyn CredentialStore,
) -> io::Result<SecretBytes> {
    let target = credential_target_at(local_root);
    let secret = store
        .load(&target)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "单实例移交凭据不存在"))?;
    validate_credential(&secret)?;
    Ok(secret)
}

/// 单写入者入口：仅已持 OS 单实例锁的首实例可调用；客户端必须只读加载。
/// 仅在凭据不存在时生成；非法持久值与后端错误均直接上抛。
pub(super) fn load_or_create_at(
    local_root: &Path,
    store: &dyn CredentialStore,
) -> io::Result<SecretBytes> {
    let target = credential_target_at(local_root);
    if let Some(secret) = store.load(&target)? {
        validate_credential(&secret)?;
        return Ok(secret);
    }

    let secret = generate_credential()?;
    store.store(&target, secret.as_bytes())?;
    Ok(secret)
}

fn validate_credential(secret: &SecretBytes) -> io::Result<()> {
    let value = secret.as_bytes();
    if value.len() != CREDENTIAL_HEX_CHARS
        || !value
            .iter()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(byte))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "单实例移交凭据必须是 64 个小写 ASCII hex 字符",
        ));
    }
    Ok(())
}

fn generate_credential() -> io::Result<SecretBytes> {
    generate_credential_with(|random| {
        getrandom::fill(random)
            .map_err(|error| io::Error::other(format!("系统随机源失败: {error}")))
    })
}

fn generate_credential_with(
    fill_random: impl FnOnce(&mut [u8]) -> io::Result<()>,
) -> io::Result<SecretBytes> {
    let mut random = Zeroizing::new([0_u8; RANDOM_BYTES]);
    fill_random(&mut random[..])?;
    let mut encoded = Zeroizing::new(String::with_capacity(CREDENTIAL_HEX_CHARS));
    for byte in random.iter() {
        write!(&mut encoded, "{byte:02x}").expect("凭据 hex 格式化失败");
    }
    Ok(SecretBytes::new(encoded.as_bytes().to_vec()))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::io;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::{
        CREDENTIAL_HEX_CHARS, credential_target_at, generate_credential, load_credential_at,
        load_or_create_at, validate_credential,
    };
    use crate::secrets::{CredentialStore, SecretBytes};

    struct MemoryStore {
        entries: Mutex<HashMap<String, Vec<u8>>>,
        stores: AtomicUsize,
    }

    impl Default for MemoryStore {
        fn default() -> Self {
            Self {
                entries: Mutex::new(HashMap::new()),
                stores: AtomicUsize::new(0),
            }
        }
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
            self.stores.fetch_add(1, Ordering::SeqCst);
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

    fn local_root(name: &str) -> PathBuf {
        PathBuf::from(format!("C:/{name}"))
    }

    #[test]
    fn target_is_scoped_by_local_root_hash_only() {
        let first = credential_target_at(&local_root("one"));
        let second = credential_target_at(&local_root("two"));
        assert!(first.starts_with("slterm/instance/handover/"));
        assert_eq!(first.len(), "slterm/instance/handover/".len() + 64);
        assert_ne!(first, second);
        assert!(!first.contains("one"));
    }

    #[test]
    fn generated_credentials_are_64_lower_hex_and_random() {
        let first = generate_credential().unwrap();
        let second = generate_credential().unwrap();
        assert_eq!(first.as_bytes().len(), CREDENTIAL_HEX_CHARS);
        validate_credential(&first).unwrap();
        validate_credential(&second).unwrap();
        assert_ne!(first.as_bytes(), second.as_bytes());
    }

    #[test]
    fn load_or_create_persists_once_and_loads_read_only() {
        let store = MemoryStore::default();
        let root = local_root("persist");
        let created = load_or_create_at(&root, &store).unwrap();
        let loaded = load_credential_at(&root, &store).unwrap();
        let again = load_or_create_at(&root, &store).unwrap();

        assert_eq!(created.as_bytes(), loaded.as_bytes());
        assert_eq!(created.as_bytes(), again.as_bytes());
        assert_eq!(store.stores.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn invalid_persisted_value_is_rejected_without_overwrite() {
        let store = MemoryStore::default();
        let root = local_root("invalid");
        let target = credential_target_at(&root);
        store
            .entries
            .lock()
            .unwrap()
            .insert(target.clone(), b"sk-test-short".to_vec());

        let error = load_or_create_at(&root, &store).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(
            store.entries.lock().unwrap().get(&target).unwrap(),
            b"sk-test-short"
        );
        assert_eq!(store.stores.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn client_load_never_creates_missing_credential() {
        let store = MemoryStore::default();
        let root = local_root("missing");
        let error = load_credential_at(&root, &store).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert_eq!(store.stores.load(Ordering::SeqCst), 0);
        assert!(store.entries.lock().unwrap().is_empty());
    }

    #[test]
    fn validate_rejects_wrong_charset_or_length() {
        for value in [vec![b'a'; 63], vec![b'A'; 64], vec![b'g'; 64]] {
            assert!(validate_credential(&SecretBytes::new(value)).is_err());
        }
        assert!(validate_credential(&SecretBytes::new(vec![b'0'; 64])).is_ok());
    }

    #[test]
    fn random_source_failure_propagates() {
        let error = super::generate_credential_with(|_| Err(io::Error::other("injected failure")))
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Other);
    }

    #[test]
    fn root_argument_is_not_treated_as_existing_store_path() {
        let root = Path::new("C:/isolated");
        assert_eq!(
            credential_target_at(root).len(),
            "slterm/instance/handover/".len() + 64
        );
    }
}
