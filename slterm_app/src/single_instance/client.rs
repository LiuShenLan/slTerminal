//! 第二实例启动前使用的一次性同步移交客户端。

use std::fmt;
use std::io::{self, Read as _, Write as _};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::HandoverIntent;
use super::auth;
use super::discovery::EndpointRecord;
use crate::secrets::SecretBytes;

const TOTAL_TIMEOUT: Duration = Duration::from_secs(5);
const RESPONSE_BUDGET: usize = 4 * 1024;

#[derive(Serialize)]
struct ClientFrame<'a> {
    nonce: &'a str,
    proof: &'a str,
    intent: HandoverIntent,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ServerHello {
    nonce: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ServerFrame {
    accepted: bool,
    proof: String,
}

/// 客户端错误不持有请求行、原始响应、凭据或服务端错误文本。
#[derive(Debug)]
pub(crate) enum HandoverError {
    Io(crate::error::RedactedError),
    InvalidCredential,
    InvalidResponse,
    ResponseTooLarge,
    UntrustedEndpoint,
    Rejected,
}

impl fmt::Display for HandoverError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "单实例移交连接或传输失败: {error}"),
            Self::InvalidCredential => formatter.write_str("单实例移交凭据不是有效 UTF-8"),
            Self::InvalidResponse => formatter.write_str("单实例移交响应无效"),
            Self::ResponseTooLarge => formatter.write_str("单实例移交响应超过大小上限"),
            Self::UntrustedEndpoint => formatter.write_str("单实例端点未通过挑战认证"),
            Self::Rejected => formatter.write_str("已有实例拒绝了移交"),
        }
    }
}

impl std::error::Error for HandoverError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for HandoverError {
    fn from(error: io::Error) -> Self {
        Self::Io(error.into())
    }
}

/// 只连接端点记录指定的 loopback 地址，经双向挑战应答提交一次移交意图。
///
/// 长期凭据只用于计算 HMAC 证明，绝不写入套接字；服务端必须回证持有同一
/// 凭据，否则视为陈旧或第三方端点。
pub(crate) fn handover(
    record: &EndpointRecord,
    credential: SecretBytes,
    intent: HandoverIntent,
) -> Result<(), HandoverError> {
    record
        .validate()
        .map_err(|_| HandoverError::InvalidResponse)?;
    if !credential.is_valid_utf8() {
        return Err(HandoverError::InvalidCredential);
    }
    let deadline = Instant::now() + TOTAL_TIMEOUT;
    let mut stream = TcpStream::connect_timeout(&record.endpoint, remaining(deadline)?)?;
    let mut buffer = Zeroizing::new(Vec::new());
    let hello: ServerHello = read_json(&mut stream, &mut buffer, deadline)?;
    if !auth::is_valid_challenge(&hello.nonce) {
        return Err(HandoverError::InvalidResponse);
    }
    let client_nonce = auth::random_challenge()?;
    let proof = Zeroizing::new(auth::client_proof(&credential, &hello.nonce, &client_nonce));
    let frame = ClientFrame {
        nonce: &client_nonce,
        proof: proof.as_str(),
        intent,
    };
    write_json(&mut stream, &frame, deadline)?;
    drop(frame);
    drop(proof);
    let response: ServerFrame = read_json(&mut stream, &mut buffer, deadline)?;
    let expected = auth::server_proof(&credential, &hello.nonce, &client_nonce);
    if !auth::proofs_match(&expected, &response.proof) {
        return Err(HandoverError::UntrustedEndpoint);
    }
    drop(credential);
    if response.accepted {
        Ok(())
    } else {
        Err(HandoverError::Rejected)
    }
}

fn write_json<T: Serialize>(
    stream: &mut TcpStream,
    value: &T,
    deadline: Instant,
) -> Result<(), HandoverError> {
    let mut encoded = Zeroizing::new(Vec::new());
    serde_json::to_writer(&mut *encoded, value)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "移交请求编码失败"))?;
    encoded.push(b'\n');
    let mut written = 0;
    while written < encoded.len() {
        stream.set_write_timeout(Some(remaining(deadline)?))?;
        match stream.write(&encoded[written..]) {
            Ok(0) => {
                return Err(io::Error::new(io::ErrorKind::WriteZero, "移交请求写入失败").into());
            }
            Ok(count) => written += count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

fn read_json<T: serde::de::DeserializeOwned>(
    stream: &mut TcpStream,
    buffer: &mut Zeroizing<Vec<u8>>,
    deadline: Instant,
) -> Result<T, HandoverError> {
    let mut chunk = Zeroizing::new([0_u8; 1024]);
    loop {
        if let Some(newline) = buffer.iter().position(|byte| *byte == b'\n') {
            if newline > RESPONSE_BUDGET {
                return Err(HandoverError::ResponseTooLarge);
            }
            let frame: Vec<u8> = buffer.drain(..=newline).collect();
            return serde_json::from_slice(&frame).map_err(|_| HandoverError::InvalidResponse);
        }
        if buffer.len() > RESPONSE_BUDGET {
            return Err(HandoverError::ResponseTooLarge);
        }
        stream.set_read_timeout(Some(remaining(deadline)?))?;
        match stream.read(&mut chunk[..]) {
            Ok(0) => {
                return Err(
                    io::Error::new(io::ErrorKind::UnexpectedEof, "移交响应提前结束").into(),
                );
            }
            Ok(count) => buffer.extend_from_slice(&chunk[..count]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) => {}
            Err(error) => return Err(error.into()),
        }
    }
}

fn remaining(deadline: Instant) -> Result<Duration, HandoverError> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        Err(io::Error::new(io::ErrorKind::TimedOut, "移交交互超过总等待上限").into())
    } else {
        Ok(remaining)
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read as _, Write as _};
    use std::net::{TcpListener, TcpStream};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    use super::super::auth;
    use super::{HandoverError, handover};
    use crate::secrets::SecretBytes;
    use crate::single_instance::HandoverIntent;
    use crate::single_instance::discovery::EndpointRecord;

    const TEST_CREDENTIAL: &str = "sk-test-handover";

    fn record(endpoint: &str) -> EndpointRecord {
        EndpointRecord {
            endpoint: endpoint.parse().unwrap(),
            process_id: 123,
        }
    }

    fn credential(value: &str) -> SecretBytes {
        SecretBytes::new(value.to_owned().into_bytes())
    }

    fn spawn_fake<F>(handler: F) -> (EndpointRecord, JoinHandle<()>)
    where
        F: FnOnce(TcpStream) + Send + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let record = record(&listener.local_addr().unwrap().to_string());
        let handle = thread::spawn(move || {
            let accept_deadline = Instant::now() + Duration::from_secs(6);
            let (stream, _) = loop {
                match listener.accept() {
                    Ok(connection) => break connection,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(Instant::now() < accept_deadline, "假服务等待连接超时");
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => panic!("假服务接受连接失败: {error}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(6)))
                .unwrap();
            stream
                .set_write_timeout(Some(Duration::from_secs(6)))
                .unwrap();
            handler(stream);
        });
        (record, handle)
    }

    fn read_frame(stream: &mut TcpStream) -> Vec<u8> {
        let mut frame = Vec::new();
        let mut byte = [0_u8; 1];
        loop {
            let count = stream.read(&mut byte).unwrap();
            assert_eq!(count, 1, "假服务读取请求时遇到 EOF");
            if byte[0] == b'\n' {
                return frame;
            }
            frame.push(byte[0]);
            assert!(frame.len() <= 128 * 1024, "客户端请求超过测试预算");
        }
    }

    fn write_line(stream: &mut TcpStream, value: &serde_json::Value) {
        let mut encoded = serde_json::to_vec(value).unwrap();
        encoded.push(b'\n');
        stream.write_all(&encoded).unwrap();
    }

    fn send_hello(stream: &mut TcpStream) -> String {
        let nonce = auth::random_challenge().unwrap();
        write_line(stream, &serde_json::json!({ "nonce": nonce }));
        nonce
    }

    fn read_client_frame(stream: &mut TcpStream) -> (Vec<u8>, serde_json::Value) {
        let raw = read_frame(stream);
        let value = serde_json::from_slice(&raw).unwrap();
        (raw, value)
    }

    fn reply_valid(
        stream: &mut TcpStream,
        server_nonce: &str,
        value: &serde_json::Value,
        accepted: bool,
    ) {
        let client_nonce = value["nonce"].as_str().unwrap();
        let proof = auth::server_proof(&credential(TEST_CREDENTIAL), server_nonce, client_nonce);
        write_line(
            stream,
            &serde_json::json!({ "accepted": accepted, "proof": proof }),
        );
    }

    fn assert_valid_client_proof(
        raw: &[u8],
        value: &serde_json::Value,
        server_nonce: &str,
    ) -> String {
        let text = String::from_utf8_lossy(raw);
        assert!(
            !text.contains(TEST_CREDENTIAL),
            "客户端帧不得携带长期凭据: {text}"
        );
        assert!(value.get("credential").is_none());
        let client_nonce = value["nonce"].as_str().unwrap().to_owned();
        let expected =
            auth::client_proof(&credential(TEST_CREDENTIAL), server_nonce, &client_nonce);
        assert_eq!(value["proof"].as_str(), Some(expected.as_str()));
        client_nonce
    }

    fn call_fake<F>(handler: F) -> Result<(), HandoverError>
    where
        F: FnOnce(TcpStream) + Send + 'static,
    {
        let (record, handle) = spawn_fake(handler);
        let result = handover(&record, credential(TEST_CREDENTIAL), HandoverIntent::Focus);
        handle.join().unwrap();
        result
    }

    #[test]
    fn client_sends_authenticated_focus_request_and_accepts_reply() {
        let error = call_fake(|mut stream| {
            let server_nonce = send_hello(&mut stream);
            let (raw, value) = read_client_frame(&mut stream);
            assert_valid_client_proof(&raw, &value, &server_nonce);
            assert_eq!(value["intent"]["kind"], "focus");
            reply_valid(&mut stream, &server_nonce, &value, true);
        });
        error.unwrap();
    }

    #[test]
    fn client_serializes_open_project_intent() {
        let (record, handle) = spawn_fake(|mut stream| {
            let server_nonce = send_hello(&mut stream);
            let (raw, value) = read_client_frame(&mut stream);
            assert_valid_client_proof(&raw, &value, &server_nonce);
            assert_eq!(value["intent"]["kind"], "open_project");
            assert_eq!(value["intent"]["project_root"], "D:/work");
            reply_valid(&mut stream, &server_nonce, &value, true);
        });
        handover(
            &record,
            credential(TEST_CREDENTIAL),
            HandoverIntent::OpenProject {
                project_root: "D:/work".to_owned(),
            },
        )
        .unwrap();
        handle.join().unwrap();
    }

    #[test]
    fn rejected_reply_maps_to_rejected_error() {
        let error = call_fake(|mut stream| {
            let server_nonce = send_hello(&mut stream);
            let (_raw, value) = read_client_frame(&mut stream);
            reply_valid(&mut stream, &server_nonce, &value, false);
        })
        .unwrap_err();
        assert!(matches!(error, HandoverError::Rejected));
    }

    #[test]
    fn invalid_or_oversized_or_extra_field_response_fails() {
        for body in [
            b"not json\n".as_slice(),
            b"{\"accepted\":true,\"extra\":1}\n".as_slice(),
            b"{}\n".as_slice(),
        ] {
            let oversized = body.len() > 5000;
            let expected_oversized = oversized;
            let error = call_fake(move |mut stream| {
                let _ = send_hello(&mut stream);
                let _ = read_client_frame(&mut stream);
                if expected_oversized {
                    stream.write_all(&vec![b' '; 5000]).unwrap();
                    stream.write_all(b"\n").unwrap();
                } else {
                    stream.write_all(body).unwrap();
                }
            })
            .unwrap_err();
            if expected_oversized {
                assert!(matches!(error, HandoverError::ResponseTooLarge));
            } else {
                assert!(matches!(error, HandoverError::InvalidResponse));
            }
        }
    }

    #[test]
    fn spoofed_endpoint_receives_no_reusable_credential_and_is_rejected() {
        let error = call_fake(|mut stream| {
            let server_nonce = send_hello(&mut stream);
            let (raw, value) = read_client_frame(&mut stream);
            assert_valid_client_proof(&raw, &value, &server_nonce);
            let text = String::from_utf8_lossy(&raw);
            assert!(!text.contains(TEST_CREDENTIAL));
            let client_nonce = value["nonce"].as_str().unwrap();
            // 攻击者不持有长期凭据，无法给出正确的服务端回证。
            let wrong =
                auth::server_proof(&credential("sk-test-attacker"), &server_nonce, client_nonce);
            write_line(
                &mut stream,
                &serde_json::json!({ "accepted": true, "proof": wrong }),
            );
        })
        .unwrap_err();
        assert!(matches!(error, HandoverError::UntrustedEndpoint));
    }

    #[test]
    fn connection_refused_is_io_error() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = listener.local_addr().unwrap();
        drop(listener);
        let error = handover(
            &record(&endpoint.to_string()),
            credential(TEST_CREDENTIAL),
            HandoverIntent::Focus,
        )
        .unwrap_err();
        assert!(matches!(error, HandoverError::Io(_)));
    }

    #[test]
    fn non_utf8_credential_rejected_before_network() {
        let error = handover(
            &record("127.0.0.1:1"),
            SecretBytes::new(vec![0xff]),
            HandoverIntent::Focus,
        )
        .unwrap_err();
        assert!(matches!(error, HandoverError::InvalidCredential));
    }

    #[test]
    fn error_display_never_contains_credential() {
        let error = call_fake(|mut stream| {
            let server_nonce = send_hello(&mut stream);
            let (_raw, value) = read_client_frame(&mut stream);
            reply_valid(&mut stream, &server_nonce, &value, false);
        })
        .unwrap_err();
        assert!(!error.to_string().contains(TEST_CREDENTIAL));
        assert!(!format!("{error:?}").contains(TEST_CREDENTIAL));
    }
    /// 传输错误信封的 Display/Debug/source 链同样不得携带凭据。
    #[test]
    fn io_error_envelope_redacts_credentials() {
        let secret = "sk-test-handover-secret-1234567890";
        let error = HandoverError::from(std::io::Error::other(format!("socket failed {secret}")));
        assert!(!error.to_string().contains(secret));
        assert!(!format!("{error:?}").contains(secret));
        if let Some(source) = std::error::Error::source(&error) {
            assert!(!source.to_string().contains(secret));
            assert!(!format!("{source:?}").contains(secret));
            assert!(std::error::Error::source(source).is_none());
        }
    }
}
