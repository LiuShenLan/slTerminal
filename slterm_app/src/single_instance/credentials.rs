//! 单实例 handover 凭据的目标、生成与只读加载语义。

use std::io;
use std::path::Path;

use zeroize::Zeroizing;

use super::auth;
use crate::platform::dirs;
use crate::secrets::{CredentialStore, SecretBytes};

const RANDOM_BYTES: usize = 32;
const CREDENTIAL_HEX_CHARS: usize = RANDOM_BYTES * 2;

/// 当前本地根下的 handover 凭据目标；路径只以无损散列进入目标。
pub(crate) fn credential_target_at(local_root: &Path) -> String {
    let hash = dirs::stable_path_hash(local_root);
    let mut target = String::from("slterm/instance/handover/");
    target.push_str(&auth::hex(&hash));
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
    if value.len() != CREDENTIAL_HEX_CHARS || !auth::is_lower_hex(value) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "单实例移交凭据必须是 64 个小写 ASCII hex 字符",
        ));
    }
    Ok(())
}

fn generate_credential() -> io::Result<SecretBytes> {
    let mut random = Zeroizing::new([0_u8; RANDOM_BYTES]);
    auth::fill_random(&mut random[..])?;
    let encoded = Zeroizing::new(auth::hex(&random[..]));
    Ok(SecretBytes::new(encoded.as_bytes().to_vec()))
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::path::PathBuf;

    use super::{credential_target_at, load_credential_at, load_or_create_at, validate_credential};
    use crate::secrets::SecretBytes;
    use crate::single_instance::test_support::MemoryCredentialStore;

    fn local_root(name: &str) -> PathBuf {
        PathBuf::from(format!("C:/{name}"))
    }

    #[test]
    fn invalid_persisted_value_is_rejected_without_overwrite() {
        let store = MemoryCredentialStore::default();
        let root = local_root("invalid");
        let target = credential_target_at(&root);
        store.insert_raw(target.clone(), b"sk-test-short".to_vec());

        let error = load_or_create_at(&root, &store).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(
            store.raw(&target).as_deref(),
            Some(b"sk-test-short".as_slice())
        );
        assert_eq!(store.store_count(), 0);
    }

    #[test]
    fn client_load_never_creates_missing_credential() {
        let store = MemoryCredentialStore::default();
        let root = local_root("missing");
        let error = load_credential_at(&root, &store).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert_eq!(store.store_count(), 0);
        assert!(store.is_empty());
    }

    #[test]
    fn validate_rejects_wrong_charset_or_length() {
        for value in [vec![b'a'; 63], vec![b'A'; 64], vec![b'g'; 64]] {
            assert!(validate_credential(&SecretBytes::new(value)).is_err());
        }
        assert!(validate_credential(&SecretBytes::new(vec![b'0'; 64])).is_ok());
    }
}
