//! 仅本机 loopback 的最小移交服务：单意图请求、凭据认证、有界线程所有权。

use std::collections::BTreeMap;
use std::io::{self, Read, Write as _};
use std::net::{IpAddr, Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use zeroize::{Zeroize as _, Zeroizing};

use super::HandoverIntent;
use super::auth;
use super::discovery::EndpointRecord;
use crate::secrets::SecretBytes;

const REQUEST_BUDGET: usize = 128 * 1024;
const RESPONSE_BUDGET: usize = 4 * 1024;
const CONNECTION_LIMIT: usize = 16;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const ACCEPT_POLL_INTERVAL: Duration = Duration::from_millis(100);

#[derive(Serialize)]
struct ServerHello {
    nonce: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ServerRequest {
    nonce: String,
    proof: String,
    intent: HandoverIntent,
}

#[derive(Serialize)]
struct ServerResponse {
    accepted: bool,
    proof: String,
}

/// 只监听 loopback 的单实例移交服务；所有线程与活跃流由本对象统一回收。
pub(crate) struct InstanceServer {
    endpoint: String,
    shutdown: Arc<AtomicBool>,
    accept: Option<JoinHandle<()>>,
    workers: Arc<Mutex<BTreeMap<u64, Worker>>>,
    termination_error: Option<(io::ErrorKind, String)>,
    shutdown_finished: bool,
}

struct Worker {
    stream: TcpStream,
    handle: JoinHandle<()>,
}

struct WorkerGuard {
    id: u64,
    workers: Arc<Mutex<BTreeMap<u64, Worker>>>,
}

impl Drop for WorkerGuard {
    fn drop(&mut self) {
        self.workers
            .lock()
            .expect("worker registry poisoned")
            .remove(&self.id);
    }
}

impl InstanceServer {
    pub(crate) fn start<F>(credential: SecretBytes, on_handover: F) -> io::Result<Self>
    where
        F: Fn(HandoverIntent) -> Result<(), super::HandoverFailure> + Send + Sync + 'static,
    {
        let listener = TcpListener::bind((IpAddr::V4(Ipv4Addr::LOCALHOST), 0))?;
        listener.set_nonblocking(true)?;
        let endpoint = listener.local_addr()?.to_string();
        let shutdown = Arc::new(AtomicBool::new(false));
        let workers = Arc::new(Mutex::new(BTreeMap::new()));
        let callback = Arc::new(on_handover);
        let credential = Arc::new(credential);
        let accept = {
            let shutdown = Arc::clone(&shutdown);
            let workers = Arc::clone(&workers);
            std::thread::Builder::new()
                .name("slterm-instance-accept".to_owned())
                .spawn(move || accept_loop(listener, credential, callback, shutdown, workers))?
        };
        Ok(Self {
            endpoint,
            shutdown,
            accept: Some(accept),
            workers,
            termination_error: None,
            shutdown_finished: false,
        })
    }

    pub(crate) fn endpoint_record(&self, process_id: u32) -> io::Result<EndpointRecord> {
        let endpoint = self
            .endpoint
            .parse()
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        let record = EndpointRecord {
            endpoint,
            process_id,
        };
        record
            .validate()
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        Ok(record)
    }

    pub(crate) fn shutdown(&mut self) -> io::Result<()> {
        if self.shutdown.swap(true, Ordering::SeqCst) {
            if self.shutdown_finished {
                // 已确认成功：幂等返回。
                return Ok(());
            }
            return Err(self.stored_termination_error());
        }
        let mut first_error = None;
        if let Some(accept) = self.accept.take()
            && let Err(error) = join(accept)
        {
            first_error = Some(error);
        }
        let workers = std::mem::take(&mut *self.workers.lock().expect("worker registry poisoned"));
        for (_, worker) in workers {
            let _ = worker.stream.shutdown(Shutdown::Both);
            if let Err(error) = join(worker.handle)
                && first_error.is_none()
            {
                first_error = Some(error);
            }
        }
        if let Some(error) = first_error {
            // 终止失败必须持久可见：重试不得把已记录的失败降级为成功。
            self.termination_error = Some((error.kind(), error.to_string()));
            Err(error)
        } else {
            self.shutdown_finished = true;
            Ok(())
        }
    }

    fn stored_termination_error(&self) -> io::Error {
        match &self.termination_error {
            Some((kind, message)) => io::Error::new(*kind, message.clone()),
            None => io::Error::other("single instance server shutdown failed"),
        }
    }
}

impl Drop for InstanceServer {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

fn accept_loop<F>(
    listener: TcpListener,
    credential: Arc<SecretBytes>,
    callback: Arc<F>,
    shutdown: Arc<AtomicBool>,
    workers: Arc<Mutex<BTreeMap<u64, Worker>>>,
) where
    F: Fn(HandoverIntent) -> Result<(), super::HandoverFailure> + Send + Sync + 'static,
{
    let mut next_id = 0_u64;
    for incoming in listener.incoming() {
        if shutdown.load(Ordering::SeqCst) {
            break;
        }
        let stream = match incoming {
            Ok(stream) => stream,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(ACCEPT_POLL_INTERVAL);
                continue;
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => {
                if !shutdown.load(Ordering::SeqCst) {
                    log::warn!("single instance accept failed: {error}");
                    std::thread::sleep(ACCEPT_POLL_INTERVAL);
                }
                continue;
            }
        };
        if shutdown.load(Ordering::SeqCst) {
            break;
        }
        let mut registry = workers.lock().expect("worker registry poisoned");
        registry.retain(|_, worker| !worker.handle.is_finished());
        if registry.len() >= CONNECTION_LIMIT {
            continue;
        }
        next_id += 1;
        let worker_stream = match stream.try_clone() {
            Ok(stream) => stream,
            Err(error) => {
                log::warn!("single instance connection clone failed: {error}");
                continue;
            }
        };
        let credential = Arc::clone(&credential);
        let callback = Arc::clone(&callback);
        let shutdown = Arc::clone(&shutdown);
        let workers_for_thread = Arc::clone(&workers);
        let handle = std::thread::Builder::new()
            .name(format!("slterm-instance-{next_id}"))
            .spawn(move || {
                let _guard = WorkerGuard {
                    id: next_id,
                    workers: workers_for_thread,
                };
                handle_connection(stream, &credential, callback.as_ref(), &shutdown);
            });
        match handle {
            Ok(handle) => {
                registry.insert(
                    next_id,
                    Worker {
                        stream: worker_stream,
                        handle,
                    },
                );
            }
            Err(error) => {
                log::warn!("single instance worker spawn failed: {error}");
            }
        }
    }
}

fn handle_connection<F>(
    mut stream: TcpStream,
    credential: &SecretBytes,
    callback: &F,
    shutdown: &AtomicBool,
) where
    F: Fn(HandoverIntent) -> Result<(), super::HandoverFailure> + Send + Sync + 'static,
{
    if stream.set_nonblocking(false).is_err()
        || stream.set_read_timeout(Some(ACCEPT_POLL_INTERVAL)).is_err()
        || stream.set_write_timeout(Some(REQUEST_TIMEOUT)).is_err()
    {
        return;
    }
    let Ok(server_nonce) = auth::random_challenge() else {
        return;
    };
    let Ok(mut hello) = serde_json::to_vec(&ServerHello {
        nonce: server_nonce.clone(),
    }) else {
        return;
    };
    if hello.len() > RESPONSE_BUDGET {
        return;
    }
    hello.push(b'\n');
    if stream.write_all(&hello).is_err() {
        return;
    }
    let mut buffer = Zeroizing::new(Vec::new());
    let Some(frame) = read_frame(
        &mut stream,
        &mut buffer,
        Instant::now() + REQUEST_TIMEOUT,
        shutdown,
    )
    .ok()
    .flatten() else {
        return;
    };
    let Ok(mut request) = serde_json::from_slice::<ServerRequest>(&frame) else {
        return;
    };
    let expected_proof = auth::client_proof(credential, &server_nonce, &request.nonce);
    let credential_ok = auth::is_valid_challenge(&request.nonce)
        && auth::proofs_match(&expected_proof, &request.proof);
    request.proof.zeroize();
    if !credential_ok {
        return;
    }
    if shutdown.load(Ordering::SeqCst) {
        return;
    }
    let accepted = callback(request.intent).is_ok();
    let proof = auth::server_proof(credential, &server_nonce, &request.nonce);
    let mut encoded = match serde_json::to_vec(&ServerResponse { accepted, proof }) {
        Ok(encoded) if encoded.len() <= RESPONSE_BUDGET => encoded,
        _ => return,
    };
    encoded.push(b'\n');
    let _ = stream.write_all(&encoded);
}

fn read_frame<R: Read>(
    reader: &mut R,
    buffer: &mut Zeroizing<Vec<u8>>,
    deadline: Instant,
    shutdown: &AtomicBool,
) -> io::Result<Option<Zeroizing<Vec<u8>>>> {
    let mut chunk = Zeroizing::new([0_u8; 1024]);
    loop {
        if shutdown.load(Ordering::SeqCst) {
            return Ok(None);
        }
        if let Some(newline) = buffer.iter().position(|byte| *byte == b'\n') {
            return Ok(Some(Zeroizing::new(buffer.drain(..=newline).collect())));
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "request timed out"));
        }
        if buffer.len() > REQUEST_BUDGET {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "request exceeds its budget",
            ));
        }
        match reader.read(&mut chunk[..]) {
            Ok(0) => {
                if buffer.is_empty() {
                    return Ok(None);
                }
                return Ok(Some(Zeroizing::new(std::mem::take(&mut **buffer))));
            }
            Ok(count) => buffer.extend_from_slice(&chunk[..count]),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) => {}
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

fn join(handle: JoinHandle<()>) -> io::Result<()> {
    handle
        .join()
        .map_err(|_| io::Error::other("single instance worker terminated unexpectedly"))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::io::{Read as _, Write as _};
    use std::net::TcpStream;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use super::super::auth;
    use super::InstanceServer;
    use crate::secrets::SecretBytes;
    use crate::single_instance::HandoverIntent;

    const CREDENTIAL: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn connect(server: &InstanceServer) -> TcpStream {
        let stream = TcpStream::connect(server.endpoint_record(1).unwrap().endpoint).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        stream
    }

    fn read_line(stream: &mut TcpStream) -> Vec<u8> {
        let mut line = Vec::new();
        let mut byte = [0_u8; 1];
        loop {
            match stream.read(&mut byte) {
                Ok(1) => {
                    if byte[0] == b'\n' {
                        return line;
                    }
                    line.push(byte[0]);
                    assert!(line.len() <= 8 * 1024, "服务端响应超过测试预算");
                }
                Ok(_) => return line,
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::ConnectionReset
                            | std::io::ErrorKind::ConnectionAborted
                            | std::io::ErrorKind::BrokenPipe
                    ) =>
                {
                    return line;
                }
                Err(error) => panic!("读取服务端响应失败: {error}"),
            }
        }
    }

    fn handshake_exchange(
        server: &InstanceServer,
        credential: &str,
        intent: serde_json::Value,
    ) -> Option<(serde_json::Value, SecretBytes, String, String)> {
        let mut stream = connect(server);
        let hello: serde_json::Value = serde_json::from_slice(&read_line(&mut stream)).ok()?;
        let server_nonce = hello["nonce"].as_str()?.to_owned();
        assert!(auth::is_valid_challenge(&server_nonce));
        let client_nonce = auth::random_challenge().unwrap();
        let secret = SecretBytes::new(credential.as_bytes().to_vec());
        let proof = auth::client_proof(&secret, &server_nonce, &client_nonce);
        let body = serde_json::json!({
            "nonce": client_nonce,
            "proof": proof,
            "intent": intent,
        });
        let mut frame = serde_json::to_vec(&body).unwrap();
        frame.push(b'\n');
        let _ = stream.write_all(&frame);
        let reply = read_line(&mut stream);
        if reply.is_empty() {
            return None;
        }
        let reply: serde_json::Value = serde_json::from_slice(&reply).ok()?;
        Some((reply, secret, server_nonce, client_nonce))
    }

    fn raw_after_hello(server: &InstanceServer, frame: &[u8]) -> Option<serde_json::Value> {
        let mut stream = connect(server);
        let hello = read_line(&mut stream);
        assert!(!hello.is_empty(), "服务端必须先发送挑战");
        let _ = stream.write_all(frame);
        let reply = read_line(&mut stream);
        if reply.is_empty() {
            return None;
        }
        serde_json::from_slice(&reply).ok()
    }

    #[test]
    fn valid_request_invokes_callback_and_replies_accepted() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let callback_seen = Arc::clone(&seen);
        let mut server = InstanceServer::start(
            SecretBytes::new(CREDENTIAL.as_bytes().to_vec()),
            move |intent| {
                callback_seen.lock().unwrap().push(intent);
                Ok(())
            },
        )
        .unwrap();
        let (reply, secret, server_nonce, client_nonce) =
            handshake_exchange(&server, CREDENTIAL, serde_json::json!({"kind": "focus"}))
                .expect("合法挑战应答必须收到响应");
        assert_eq!(reply["accepted"], true);
        assert!(auth::proofs_match(
            reply["proof"].as_str().unwrap(),
            &auth::server_proof(&secret, &server_nonce, &client_nonce),
        ));
        assert_eq!(*seen.lock().unwrap(), vec![HandoverIntent::Focus]);
        server.shutdown().unwrap();
    }

    #[test]
    fn invalid_credential_never_invokes_callback() {
        let called = Arc::new(Mutex::new(false));
        let flag = Arc::clone(&called);
        let mut server = InstanceServer::start(
            SecretBytes::new(CREDENTIAL.as_bytes().to_vec()),
            move |_| {
                *flag.lock().unwrap() = true;
                Ok(())
            },
        )
        .unwrap();
        let reply = handshake_exchange(
            &server,
            "sk-test-wrong",
            serde_json::json!({"kind": "focus"}),
        );
        assert!(reply.is_none());
        assert!(!*called.lock().unwrap());
        server.shutdown().unwrap();
    }

    #[test]
    fn callback_failure_replies_not_accepted() {
        let mut server =
            InstanceServer::start(SecretBytes::new(CREDENTIAL.as_bytes().to_vec()), |_| {
                Err(crate::single_instance::HandoverFailure::Closing)
            })
            .unwrap();
        let (reply, secret, server_nonce, client_nonce) =
            handshake_exchange(&server, CREDENTIAL, serde_json::json!({"kind": "focus"})).unwrap();
        assert_eq!(reply["accepted"], false);
        assert!(auth::proofs_match(
            reply["proof"].as_str().unwrap(),
            &auth::server_proof(&secret, &server_nonce, &client_nonce),
        ));
        server.shutdown().unwrap();
    }

    #[test]
    fn malformed_oversized_and_unknown_intent_requests_fail_closed() {
        let called = Arc::new(Mutex::new(0));
        let flag = Arc::clone(&called);
        let mut server = InstanceServer::start(
            SecretBytes::new(CREDENTIAL.as_bytes().to_vec()),
            move |_| {
                *flag.lock().unwrap() += 1;
                Ok(())
            },
        )
        .unwrap();
        for frame in [
            b"not json\n".to_vec(),
            {
                let mut value = vec![b' '; 256 * 1024];
                value.push(b'\n');
                value
            },
            serde_json::to_vec(&serde_json::json!({
                "credential": CREDENTIAL,
                "intent": {"kind": "new_terminal"}
            }))
            .unwrap()
            .into_iter()
            .chain(Some(b'\n'))
            .collect(),
        ] {
            assert!(raw_after_hello(&server, &frame).is_none());
        }
        // 封闭意图枚举：即使证明有效，未知意图也不得调用回调。
        let mut stream = connect(&server);
        let hello: serde_json::Value = serde_json::from_slice(&read_line(&mut stream)).unwrap();
        let server_nonce = hello["nonce"].as_str().unwrap().to_owned();
        let client_nonce = auth::random_challenge().unwrap();
        let proof = auth::client_proof(
            &SecretBytes::new(CREDENTIAL.as_bytes().to_vec()),
            &server_nonce,
            &client_nonce,
        );
        let mut frame = serde_json::to_vec(&serde_json::json!({
            "nonce": client_nonce,
            "proof": proof,
            "intent": {"kind": "new_terminal"}
        }))
        .unwrap();
        frame.push(b'\n');
        let _ = stream.write_all(&frame);
        assert!(read_line(&mut stream).is_empty());
        assert_eq!(*called.lock().unwrap(), 0);
        server.shutdown().unwrap();
    }

    #[test]
    fn shutdown_is_idempotent_and_joins_threads() {
        let mut server =
            InstanceServer::start(SecretBytes::new(CREDENTIAL.as_bytes().to_vec()), |_| Ok(()))
                .unwrap();
        server.shutdown().unwrap();
        server.shutdown().unwrap();
    }

    #[test]
    fn shutdown_failure_stays_visible_across_retries() {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
        let panicked = std::thread::spawn(|| panic!("injected accept panic"));
        let mut server = InstanceServer {
            endpoint: "127.0.0.1:1".to_owned(),
            shutdown: Arc::new(AtomicBool::new(false)),
            accept: Some(panicked),
            workers: Arc::new(Mutex::new(BTreeMap::new())),
            termination_error: None,
            shutdown_finished: false,
        };
        let first = server.shutdown().unwrap_err();
        let second = server.shutdown().unwrap_err();
        let third = server.shutdown().unwrap_err();
        std::panic::set_hook(previous);
        assert_eq!(first.kind(), second.kind());
        assert_eq!(second.kind(), third.kind());
        assert_eq!(first.to_string(), second.to_string());
        assert_eq!(second.to_string(), third.to_string());
        assert!(
            server.shutdown.load(Ordering::SeqCst),
            "重复关闭不得重开监听语义"
        );
    }
}
