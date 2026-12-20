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
use super::discovery::EndpointRecord;
use crate::secrets::SecretBytes;

const REQUEST_BUDGET: usize = 128 * 1024;
const RESPONSE_BUDGET: usize = 4 * 1024;
const CONNECTION_LIMIT: usize = 16;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const ACCEPT_POLL_INTERVAL: Duration = Duration::from_millis(100);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ServerRequest {
    credential: String,
    intent: HandoverIntent,
}

#[derive(Serialize)]
struct ServerResponse {
    accepted: bool,
}

/// 只监听 loopback 的单实例移交服务；所有线程与活跃流由本对象统一回收。
pub(crate) struct InstanceServer {
    endpoint: String,
    shutdown: Arc<AtomicBool>,
    accept: Option<JoinHandle<()>>,
    workers: Arc<Mutex<BTreeMap<u64, Worker>>>,
    termination_error: Option<io::Error>,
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
            if let Some(error) = &self.termination_error {
                log::warn!("single instance server previously failed during shutdown: {error}");
            }
            return Ok(());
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
            self.termination_error = Some(io::Error::new(error.kind(), error.to_string()));
            Err(error)
        } else {
            Ok(())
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
    let mut supplied_credential = std::mem::take(&mut request.credential);
    let credential_ok = credential_matches(credential, &supplied_credential);
    supplied_credential.zeroize();
    if !credential_ok {
        return;
    }
    if shutdown.load(Ordering::SeqCst) {
        return;
    }
    let accepted = callback(request.intent).is_ok();
    let mut encoded = match serde_json::to_vec(&ServerResponse { accepted }) {
        Ok(encoded) if encoded.len() <= RESPONSE_BUDGET => encoded,
        _ => return,
    };
    encoded.push(b'\n');
    let _ = stream.write_all(&encoded);
}

fn credential_matches(expected: &SecretBytes, actual: &str) -> bool {
    let expected = expected.as_bytes();
    let actual = actual.as_bytes();
    let mut difference = 0_u8;
    for (left, right) in expected.iter().zip(actual) {
        difference |= left ^ right;
    }
    difference == 0 && expected.len() == actual.len()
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
    use std::io::{Read as _, Write as _};
    use std::net::TcpStream;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use super::InstanceServer;
    use crate::secrets::SecretBytes;
    use crate::single_instance::HandoverIntent;

    const CREDENTIAL: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn request(server: &InstanceServer, frame: &[u8]) -> Option<serde_json::Value> {
        let mut stream = TcpStream::connect(server.endpoint_record(1).unwrap().endpoint).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let _ = stream.write_all(frame);
        let mut reply = Vec::new();
        let _ = stream.read_to_end(&mut reply);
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
        let body = serde_json::json!({
            "credential": CREDENTIAL,
            "intent": {"kind": "focus"}
        });
        let mut frame = serde_json::to_vec(&body).unwrap();
        frame.push(b'\n');
        let reply = request(&server, &frame).unwrap();
        assert_eq!(reply["accepted"], true);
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
        let body = serde_json::json!({
            "credential": "sk-test-wrong",
            "intent": {"kind": "focus"}
        });
        let mut frame = serde_json::to_vec(&body).unwrap();
        frame.push(b'\n');
        assert!(request(&server, &frame).is_none());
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
        let body = serde_json::json!({
            "credential": CREDENTIAL,
            "intent": {"kind": "focus"}
        });
        let mut frame = serde_json::to_vec(&body).unwrap();
        frame.push(b'\n');
        let reply = request(&server, &frame).unwrap();
        assert_eq!(reply["accepted"], false);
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
            assert!(request(&server, &frame).is_none());
        }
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
}
