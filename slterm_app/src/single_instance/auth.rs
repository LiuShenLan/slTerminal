//! 单实例移交的双向 HMAC-SHA256 挑战应答。
//!
//! 长期凭据永不出现在线上：服务端先发随机挑战，客户端只在挑战上提交
//! HMAC 证明；服务端再以同一挑战对与客户端随机数回证，客户端据此确认
//! 对端持有凭据。

use crate::secrets::SecretBytes;

const CHALLENGE_BYTES: usize = 32;
const HEX_CHARS: usize = CHALLENGE_BYTES * 2;
const DOMAIN: &[u8] = b"slterm-instance-handover-v1\0";

/// 填充系统随机字节；错误文案统一且不插值调用方数据。
pub(super) fn fill_random(buffer: &mut [u8]) -> std::io::Result<()> {
    getrandom::fill(buffer)
        .map_err(|error| std::io::Error::other(format!("系统随机源失败: {error}")))
}

/// 生成 64 个小写 hex 的 32 字节随机挑战。
pub(super) fn random_challenge() -> std::io::Result<String> {
    let mut bytes = [0_u8; CHALLENGE_BYTES];
    fill_random(&mut bytes)?;
    Ok(hex(&bytes))
}

pub(super) fn is_valid_challenge(value: &str) -> bool {
    value.len() == HEX_CHARS && is_lower_hex(value.as_bytes())
}

/// 小写 ASCII hex 字符判定；长度由调用方按契约核对。
pub(super) fn is_lower_hex(value: &[u8]) -> bool {
    value
        .iter()
        .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

pub(super) fn client_proof(
    credential: &SecretBytes,
    server_nonce: &str,
    client_nonce: &str,
) -> String {
    proof(credential, b"client", server_nonce, client_nonce)
}

pub(super) fn server_proof(
    credential: &SecretBytes,
    server_nonce: &str,
    client_nonce: &str,
) -> String {
    proof(credential, b"server", server_nonce, client_nonce)
}

fn proof(credential: &SecretBytes, role: &[u8], server_nonce: &str, client_nonce: &str) -> String {
    let mut message = Vec::with_capacity(
        DOMAIN.len() + role.len() + 1 + server_nonce.len() + 1 + client_nonce.len(),
    );
    message.extend_from_slice(DOMAIN);
    message.extend_from_slice(role);
    message.push(0);
    message.extend_from_slice(server_nonce.as_bytes());
    message.push(0);
    message.extend_from_slice(client_nonce.as_bytes());
    hex(&credential.hmac_sha256(&message))
}

pub(super) fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        encoded.push(DIGITS[(byte >> 4) as usize] as char);
        encoded.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    encoded
}

/// 定长比较证明，避免按字节短路泄漏信息。
pub(super) fn proofs_match(expected: &str, actual: &str) -> bool {
    let expected = expected.as_bytes();
    let actual = actual.as_bytes();
    if expected.len() != actual.len() {
        return false;
    }
    let mut difference = 0_u8;
    for (left, right) in expected.iter().zip(actual) {
        difference |= left ^ right;
    }
    difference == 0
}

#[cfg(test)]
mod tests {
    use super::{client_proof, is_valid_challenge, proofs_match, random_challenge, server_proof};
    use crate::single_instance::test_support::credential;

    #[test]
    fn challenges_are_random_lower_hex() {
        let first = random_challenge().unwrap();
        let second = random_challenge().unwrap();
        assert!(is_valid_challenge(&first));
        assert!(is_valid_challenge(&second));
        assert_ne!(first, second);
        assert!(!is_valid_challenge("ABCDEF"));
    }

    #[test]
    fn proof_binds_role_credential_and_both_nonces() {
        let secret = credential("sk-test-instance");
        let client = client_proof(&secret, "a1", "b2");
        let server = server_proof(&secret, "a1", "b2");
        assert_ne!(client, server, "客户端与服务端证明必须域分离");
        assert_ne!(
            client,
            client_proof(&secret, "a2", "b2"),
            "挑战变化必须改变证明"
        );
        assert_ne!(
            client,
            client_proof(&credential("sk-test-other"), "a1", "b2"),
            "凭据变化必须改变证明"
        );
        assert!(proofs_match(&client, &client));
        assert!(!proofs_match(&client, &server));
        assert!(!proofs_match(&client, "short"));
    }
}
