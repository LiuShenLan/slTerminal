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

use std::io::{self, Read};

use serde::{Deserialize, Serialize};

pub(crate) use service::SingleInstanceService;
pub(crate) use startup::{InstanceStartup, start_instance};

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

fn is_retryable_io(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
    )
}
