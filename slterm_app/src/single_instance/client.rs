//! 第二实例启动前使用的一次性同步移交客户端。

use std::fmt;
use std::io::{self, Read as _, Write as _};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::HandoverIntent;
use super::discovery::EndpointRecord;
use crate::secrets::SecretBytes;

const TOTAL_TIMEOUT: Duration = Duration::from_secs(5);
const RESPONSE_BUDGET: usize = 4 * 1024;

#[derive(Serialize)]
struct ClientFrame<'a> {
    credential: &'a str,
    intent: HandoverIntent,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ServerFrame {
    accepted: bool,
}

/// 客户端错误不持有请求行、原始响应、凭据或服务端错误文本。
#[derive(Debug)]
pub(crate) enum HandoverError {
    Io(io::Error),
    InvalidCredential,
    InvalidResponse,
    ResponseTooLarge,
    Rejected,
}

impl fmt::Display for HandoverError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "单实例移交连接或传输失败: {error}"),
            Self::InvalidCredential => formatter.write_str("单实例移交凭据不是有效 UTF-8"),
            Self::InvalidResponse => formatter.write_str("单实例移交响应无效"),
            Self::ResponseTooLarge => formatter.write_str("单实例移交响应超过大小上限"),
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
        Self::Io(error)
    }
}

/// 只连接端点记录指定的 loopback 地址，提交一次凭据认证的移交意图。
pub(crate) fn handover(
    record: &EndpointRecord,
    credential: SecretBytes,
    intent: HandoverIntent,
) -> Result<(), HandoverError> {
    record
        .validate()
        .map_err(|_| HandoverError::InvalidResponse)?;
    let credential = credential
        .into_string()
        .ok_or(HandoverError::InvalidCredential)?;
    let frame = ClientFrame {
        credential: credential.as_str(),
        intent,
    };
    let deadline = Instant::now() + TOTAL_TIMEOUT;
    let mut stream = TcpStream::connect_timeout(&record.endpoint, remaining(deadline)?)?;
    let mut buffer = Zeroizing::new(Vec::new());
    write_json(&mut stream, &frame, deadline)?;
    drop(frame);
    drop(credential);
    let response: ServerFrame = read_json(&mut stream, &mut buffer, deadline)?;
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
            let frame = read_frame(&mut stream);
            let value: serde_json::Value = serde_json::from_slice(&frame).unwrap();
            assert_eq!(value["credential"], TEST_CREDENTIAL);
            assert_eq!(value["intent"]["kind"], "focus");
            stream.write_all(br#"{"accepted":true}"#).unwrap();
            stream.write_all(b"\n").unwrap();
        });
        error.unwrap();
    }

    #[test]
    fn client_serializes_open_project_intent() {
        let (record, handle) = spawn_fake(|mut stream| {
            let frame = read_frame(&mut stream);
            let value: serde_json::Value = serde_json::from_slice(&frame).unwrap();
            assert_eq!(value["intent"]["kind"], "open_project");
            assert_eq!(value["intent"]["project_root"], "D:/work");
            stream.write_all(br#"{"accepted":true}"#).unwrap();
            stream.write_all(b"\n").unwrap();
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
            let _ = read_frame(&mut stream);
            stream.write_all(br#"{"accepted":false}"#).unwrap();
            stream.write_all(b"\n").unwrap();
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
                let _ = read_frame(&mut stream);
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
            let _ = read_frame(&mut stream);
            stream.write_all(br#"{"accepted":false}"#).unwrap();
            stream.write_all(b"\n").unwrap();
        })
        .unwrap_err();
        assert!(!error.to_string().contains(TEST_CREDENTIAL));
        assert!(!format!("{error:?}").contains(TEST_CREDENTIAL));
    }
}
