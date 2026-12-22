//! 单实例启动与最小移交：OS 锁 + 仅 Focus / OpenProject 两种本机意图。
//!
//! 本模块不提供快照、事件流或远程控制能力。

mod auth;
mod client;
mod credentials;
mod discovery;
mod server;
mod service;
mod startup;

#[cfg(test)]
mod test_support;

use std::io::{self, Read, Write};
use std::time::Duration;

use serde::{Deserialize, Serialize};

pub(crate) use service::SingleInstanceService;
pub(crate) use startup::{InstanceStartup, start_instance};

/// 单次移交交互的总等待上限。
pub(super) const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
/// 请求帧字节预算（客户端到服务端）。
pub(super) const REQUEST_BUDGET: usize = 128 * 1024;
/// 响应帧字节预算（服务端到客户端）。
pub(super) const RESPONSE_BUDGET: usize = 4 * 1024;

/// 服务端问候与响应的共享线协议形态。
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ServerHello {
    pub(super) nonce: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ServerResponse {
    pub(super) accepted: bool,
    pub(super) proof: String,
}

/// 第二实例向首实例表达的唯一两类启动意图。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum HandoverIntent {
    Focus,
    OpenProject { project_root: String },
}

/// 首实例处理移交意图的封闭失败原因；不携带路径或底层文本。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HandoverFailure {
    Closing,
    Unauthorized,
    InvalidRequest,
    NotReady,
    QueueFull,
}

/// 读取一次可重试的阻塞 I/O：可重试错误返回 None，由调用方复核截止时间并重试。
pub(super) fn read_once<R: Read>(reader: &mut R, buffer: &mut [u8]) -> io::Result<Option<usize>> {
    match reader.read(buffer) {
        Ok(count) => Ok(Some(count)),
        Err(error) if is_retryable_io(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

/// 写入一次可重试的阻塞 I/O：可重试错误返回 None，由调用方复核截止时间并重试。
pub(super) fn write_once<W: Write>(writer: &mut W, buffer: &[u8]) -> io::Result<Option<usize>> {
    match writer.write(buffer) {
        Ok(count) => Ok(Some(count)),
        Err(error) if is_retryable_io(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

fn is_retryable_io(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
    )
}
