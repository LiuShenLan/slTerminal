//! 终端启动环境快照：注册表读取只在进程启动前或后台执行体进行。
//!
//! 前台启动终端只消费最近一次已发布快照并做内存合并，不执行注册表 I/O。

use std::sync::{Arc, Mutex};

use slterm_terminal::tty::EnvironmentSnapshot;

use super::system_proxy::SystemProxy;

/// 终端启动所需的外部环境快照。
#[derive(Clone, Debug)]
pub(crate) struct LocalEnvironmentSnapshot {
    environment: Option<EnvironmentSnapshot>,
    proxy: Option<SystemProxy>,
}

impl LocalEnvironmentSnapshot {
    pub(crate) fn environment(&self) -> Option<&EnvironmentSnapshot> {
        self.environment.as_ref()
    }

    pub(crate) fn proxy(&self) -> Option<&SystemProxy> {
        self.proxy.as_ref()
    }

    #[cfg(test)]
    pub(crate) fn from_parts(
        environment: Option<EnvironmentSnapshot>,
        proxy: Option<SystemProxy>,
    ) -> Self {
        Self { environment, proxy }
    }
}

static SNAPSHOT: Mutex<Option<Arc<LocalEnvironmentSnapshot>>> = Mutex::new(None);

fn read_blocking_snapshot() -> std::io::Result<LocalEnvironmentSnapshot> {
    let environment = slterm_terminal::tty::read_environment_snapshot()?;
    let proxy = super::system_proxy::read();
    Ok(LocalEnvironmentSnapshot {
        environment: Some(environment),
        proxy,
    })
}

fn publish_snapshot(snapshot: Arc<LocalEnvironmentSnapshot>) {
    let mut slot = SNAPSHOT.lock().unwrap_or_else(|error| error.into_inner());
    *slot = Some(snapshot);
}

/// 进入 GPUI 前预热一次环境与代理快照；失败保留空快照并回退正常启动语义。
pub(crate) fn warm_for_process_start() {
    match read_blocking_snapshot() {
        Ok(snapshot) => publish_snapshot(Arc::new(snapshot)),
        Err(error) => log::warn!("终端环境快照预热失败，回退原生进程环境继承: {error}"),
    }
}

/// 后台执行体刷新入口；读取失败返回 `None` 并保留上一份已发布快照。
pub(crate) fn read_for_refresh() -> Option<Arc<LocalEnvironmentSnapshot>> {
    match read_blocking_snapshot() {
        Ok(snapshot) => Some(Arc::new(snapshot)),
        Err(error) => {
            log::warn!("终端环境快照后台刷新失败，保留上一份快照: {error}");
            None
        }
    }
}

pub(crate) fn publish_refreshed(snapshot: Arc<LocalEnvironmentSnapshot>) {
    publish_snapshot(snapshot);
}

/// 非阻塞读取最近一份快照；尚未预热或已复位时返回 `None`。
pub(crate) fn cached_snapshot() -> Option<Arc<LocalEnvironmentSnapshot>> {
    SNAPSHOT
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn replace_cache(
        next: Option<Arc<LocalEnvironmentSnapshot>>,
    ) -> Option<Arc<LocalEnvironmentSnapshot>> {
        let mut slot = SNAPSHOT.lock().unwrap_or_else(|error| error.into_inner());
        std::mem::replace(&mut *slot, next)
    }

    #[test]
    fn foreground_local_options_consumes_preloaded_snapshot() {
        let previous = replace_cache(None);
        warm_for_process_start();
        let snapshot = cached_snapshot().expect("预热的终端启动快照必须可读");
        assert!(snapshot.environment().is_some());
        let options = crate::gpui_terminal::session::local_options(
            None,
            false,
            crate::gpui_terminal::PaneId(1),
            None,
            crate::gpui_terminal::session::LocalOptionsPolicy::default(),
        )
        .expect("前台启动选项必须可构造");
        assert!(
            options.env_is_complete,
            "预热快照必须让终端环境在内存中完整组装"
        );
        replace_cache(previous);
    }

    #[test]
    fn published_snapshot_is_shared_and_replaced_atomically() {
        let previous = replace_cache(Some(Arc::new(LocalEnvironmentSnapshot::from_parts(
            None,
            Some(SystemProxy::default()),
        ))));
        let first = cached_snapshot().expect("已发布快照必须可读");
        let second = cached_snapshot().expect("重复读取必须返回同一快照");
        assert!(Arc::ptr_eq(&first, &second));

        publish_refreshed(Arc::new(LocalEnvironmentSnapshot::from_parts(None, None)));
        let replaced = cached_snapshot().expect("替换后必须可读");
        assert!(!Arc::ptr_eq(&first, &replaced));
        assert!(replaced.proxy().is_none());
        replace_cache(previous);
    }
}
