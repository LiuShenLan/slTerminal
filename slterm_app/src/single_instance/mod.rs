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
