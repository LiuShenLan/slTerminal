//! WinRT toast 投递与 AUMID 注册(照上游平台层裁剪)。
//!
//! 常驻 MTA worker 持有全部 WinRT 对象:Show 是跨进程 RPC,永不上事件
//! 循环;成功 Show 不足以让 Activated 回调存活,活通知对象必须保留
//! (有界 64 条,溢出丢最老)。AUMID 走 `HKCU\Software\Classes\
//! AppUserModelId\<AUMID>` 注册表路线:免 COM、免快捷方式、免安装器、
//! 免管理员,幂等重写即自愈。

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, mpsc};

use ::windows::Data::Xml::Dom::XmlDocument;
use ::windows::Foundation::TypedEventHandler;
use ::windows::UI::Notifications::{
    ToastActivatedEventArgs, ToastNotification, ToastNotificationManager,
};
use ::windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use ::windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use ::windows::core::{IInspectable, Interface};
use slterm_settings::NotificationDuration;
use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegSetKeyValueW};

use super::{ToastAction, ToastActivation};

/// AppUserModelID(toast 归因/任务栏归组;值锚点归 P-3)。
pub(super) const AUMID: &str = crate::brand::WINDOWS_APP_ID;

/// worker 队列上限:满即丢(通知是 best-effort,不阻塞调用方)。
#[cfg_attr(test, allow(dead_code))] // 测试构建不投递真实 toast(见父模块)。
const QUEUE_CAPACITY: usize = 32;
/// 活通知保留量:不足会提前释放 Activated 回调。
#[cfg_attr(test, allow(dead_code))]
const LIVE_RETENTION: usize = 64;

struct Request {
    title: String,
    body: String,
    open: Option<ToastActivation>,
    actions: Vec<ToastAction>,
}

/// 常驻通知 worker 的所有权：sender 与线程句柄同属一个槽位，关闭时两者一起回收。
struct Worker {
    sender: Option<mpsc::SyncSender<Request>>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Worker {
    fn start(runner: impl FnOnce(mpsc::Receiver<Request>) + Send + 'static) -> Option<Self> {
        let (sender, receiver) = mpsc::sync_channel(QUEUE_CAPACITY);
        match std::thread::Builder::new()
            .name("slterm-native-notifications".into())
            .spawn(move || runner(receiver))
        {
            Ok(handle) => Some(Self {
                sender: Some(sender),
                handle: Some(handle),
            }),
            Err(error) => {
                log::warn!("notify: could not start native worker: {error}");
                None
            }
        }
    }
}

static WORKER: Mutex<Option<Worker>> = Mutex::new(None);

#[cfg_attr(test, allow(dead_code))] // 测试构建只走 show_sync 诊断面。
pub(super) fn enqueue(
    title: &str,
    body: &str,
    open: Option<ToastActivation>,
    actions: Vec<ToastAction>,
) {
    let request = Request {
        title: title.to_owned(),
        body: body.to_owned(),
        open,
        actions,
    };
    enqueue_to(&WORKER, request, || Worker::start(run));
}

fn enqueue_to(
    slot: &Mutex<Option<Worker>>,
    request: Request,
    mut start: impl FnMut() -> Option<Worker>,
) {
    let sender = {
        let mut guard = slot.lock().unwrap_or_else(|error| error.into_inner());
        if !guard.as_ref().is_some_and(|worker| worker.sender.is_some()) {
            *guard = start();
        }
        guard.as_ref().and_then(|worker| worker.sender.clone())
    };
    let Some(sender) = sender else { return };
    let request = match sender.try_send(request) {
        Ok(()) => return,
        Err(mpsc::TrySendError::Full(_)) => {
            log::warn!("notify: native queue full; dropping toast");
            return;
        }
        Err(mpsc::TrySendError::Disconnected(request)) => {
            log::warn!("notify: native worker disconnected; restarting");
            request
        }
    };
    shutdown_slot(slot);
    let sender = {
        let mut guard = slot.lock().unwrap_or_else(|error| error.into_inner());
        *guard = start();
        guard.as_ref().and_then(|worker| worker.sender.clone())
    };
    let Some(sender) = sender else { return };
    match sender.try_send(request) {
        Ok(()) => {}
        Err(mpsc::TrySendError::Full(_)) => {
            log::warn!("notify: native queue full; dropping toast")
        }
        Err(mpsc::TrySendError::Disconnected(_)) => {
            log::warn!("notify: native worker unavailable after restart")
        }
    }
}

fn shutdown_slot(slot: &Mutex<Option<Worker>>) {
    let worker = {
        let mut guard = slot.lock().unwrap_or_else(|error| error.into_inner());
        guard.take()
    };
    let Some(mut worker) = worker else { return };
    // 先释放 sender 让 receiver 排空并退出，再 join 线程。
    drop(worker.sender.take());
    if let Some(handle) = worker.handle.take()
        && handle.join().is_err()
    {
        log::warn!("notify: native worker terminated abnormally");
    }
}

/// 关闭常驻通知 worker 并回收线程；同进程重启后下一次投递会重新建 worker。
pub(super) fn shutdown() {
    shutdown_slot(&WORKER);
}

#[cfg_attr(test, allow(dead_code))]
fn run(receiver: mpsc::Receiver<Request>) {
    // 全部 WinRT 对象活在这条 MTA 线程;回调只向壳事件队列投递。
    let init = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let owns_com = init.is_ok();
    if init.is_err() && init != RPC_E_CHANGED_MODE {
        log::warn!("notify: COM initialization failed: {init:?}");
        return;
    }
    let mut live = VecDeque::new();
    for request in receiver {
        // 时长是设置键的消费面:在组装 xml 的 worker 处读当前值。
        let duration = crate::settings_store::load_runtime_settings().notification_duration;
        match show_request(request, duration) {
            Ok(notification) => {
                if live.len() == LIVE_RETENTION {
                    live.pop_front();
                }
                live.push_back(notification);
            }
            Err(error) => log::warn!("notify: native delivery failed: {error}"),
        }
    }
    drop(live);
    if owns_com {
        unsafe { CoUninitialize() };
    }
}

/// 诊断通道的同步投递(CLI 进程;当前线程初始化 MTA)。
pub(super) fn show_sync(title: &str, body: &str) -> Result<(), String> {
    let init = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let owns_com = init.is_ok();
    if init.is_err() && init != RPC_E_CHANGED_MODE {
        return Err(format!("COM initialization failed: {init:?}"));
    }
    let duration = crate::settings_store::load_runtime_settings().notification_duration;
    let result = show_request(
        Request {
            title: title.to_owned(),
            body: body.to_owned(),
            open: None,
            actions: Vec::new(),
        },
        duration,
    );
    // 顺序红线:WinRT 对象必须先于 CoUninitialize 释放。反过来(release
    // 一个仍活着的 ToastNotification)会访问已拆的 COM apartment,
    // 真机实测 0xc0000005。
    let outcome = match result {
        Ok(notification) => {
            drop(notification);
            Ok(())
        }
        Err(error) => Err(error.to_string()),
    };
    if owns_com {
        unsafe { CoUninitialize() };
    }
    outcome
}

fn show_request(
    request: Request,
    duration: NotificationDuration,
) -> ::windows::core::Result<ToastNotification> {
    ensure_aumid();
    let icon = icon_path();
    let document = XmlDocument::new()?;
    document.LoadXml(&xml(&request, duration, icon.as_deref()).into())?;
    let notification = ToastNotification::CreateToastNotification(&document)?;
    notification.Activated(&TypedEventHandler::<ToastNotification, IInspectable>::new(
        move |_, args| {
            let argument = args
                .as_ref()
                .and_then(|args| args.cast::<ToastActivatedEventArgs>().ok())
                .and_then(|args| args.Arguments().ok())
                .map(|value| value.to_string())
                .unwrap_or_default();
            if argument.is_empty() {
                if let Some(open) = &request.open {
                    open();
                }
            } else if let Some(index) = argument
                .strip_prefix("choice-")
                .and_then(|id| id.parse::<usize>().ok())
                && let Some(action) = request.actions.get(index)
            {
                (action.activate)();
            }
            Ok(())
        },
    ))?;
    ToastNotificationManager::CreateToastNotifierWithId(&AUMID.into())?.Show(&notification)?;
    Ok(notification)
}

/// ToastGeneric 文档:标题/正文转义、控制字符过滤、可选 logo、动作按钮
/// (最多 5 个)与 duration 槽(Default 不注入,与上游逐字节一致)。
fn xml(request: &Request, duration: NotificationDuration, icon: Option<&Path>) -> String {
    let duration = duration_attribute(duration)
        .map(|value| format!(" duration=\"{value}\""))
        .unwrap_or_default();
    let mut xml = format!(
        "<toast{duration}><visual><binding template=\"ToastGeneric\"><text>{}</text><text>{}</text>",
        escape(&request.title),
        escape(&request.body),
    );
    if let Some(path) = icon {
        xml.push_str(&format!(
            "<image placement=\"appLogoOverride\" src=\"{}\"/>",
            escape(&path.to_string_lossy())
        ));
    }
    xml.push_str("</binding></visual>");
    if !request.actions.is_empty() {
        xml.push_str("<actions>");
        for (index, action) in request.actions.iter().take(5).enumerate() {
            xml.push_str(&format!(
                "<action content=\"{}\" arguments=\"choice-{index}\" activationType=\"foreground\"/>",
                escape(&action.label)
            ));
        }
        xml.push_str("</actions>");
    }
    xml.push_str("</toast>");
    xml
}

/// 设置键 `notification_duration` → WinRT 合法 duration 属性。WinRT toast
/// 只有 short/long 两档:5/10s 归 short,30/90s 与 persistent 归 long
/// (系统通道没有常驻档,persistent 取最大合法时长;壳内卡片时长另归 05)。
pub(super) fn duration_attribute(duration: NotificationDuration) -> Option<&'static str> {
    match duration {
        NotificationDuration::Default => None,
        NotificationDuration::Short => Some("short"),
        NotificationDuration::Long => Some("long"),
    }
}

fn escape(text: &str) -> String {
    text.chars()
        .filter(|c| is_xml_char(*c))
        .collect::<String>()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// XML 1.0 合法字符集：排除控制符与 U+FFFE/U+FFFF 等非字符。
fn is_xml_char(character: char) -> bool {
    matches!(
        character,
        '\u{9}' | '\u{A}' | '\u{D}'
            | '\u{20}'..='\u{D7FF}'
            | '\u{E000}'..='\u{FFFD}'
            | '\u{10000}'..='\u{10FFFF}'
    )
}

// ─── AUMID 注册(HKCU,免 COM/管理员) ──────────────────────────────────

/// 幂等注册;进程内缓存,失败下次投递再试(自愈语义)。
pub(super) fn ensure_aumid() {
    static REGISTERED: Mutex<bool> = Mutex::new(false);
    let mut registered = REGISTERED.lock().unwrap_or_else(|error| error.into_inner());
    if *registered {
        return;
    }
    match register_aumid() {
        Ok(()) => *registered = true,
        Err(error) => {
            log::warn!("notify: AUMID registration failed (toast may not appear): {error}")
        }
    }
}

/// 写 `DisplayName` + `IconUri`(有图标资产时);`RegSetKeyValueW` 自动建
/// 缺失的子键链。图标 best-effort:写失败只丢 logo,不丢 toast。
pub(super) fn register_aumid() -> Result<(), String> {
    let subkey = format!(r"Software\Classes\AppUserModelId\{AUMID}");
    set_reg_sz(&subkey, "DisplayName", crate::brand::NAME)?;
    match icon_path() {
        Some(icon) => set_reg_sz(&subkey, "IconUri", &icon.display().to_string())?,
        None => log::debug!("notify: toast icon not materialized; banner shows no logo"),
    }
    Ok(())
}

/// Toast 图标候选：只认随包母版布局 `assets/app-icon.png`。
fn icon_candidates(exe_directory: Option<&Path>) -> Vec<PathBuf> {
    exe_directory
        .map(|directory| directory.join("assets").join("app-icon.png"))
        .into_iter()
        .collect()
}

/// 物化/发现的 logo 路径(诊断命令打印)。
pub(super) fn icon_path() -> Option<PathBuf> {
    let directory = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    icon_candidates(directory.as_deref())
        .into_iter()
        .find(|path| path.is_file())
}

/// 设一个 HKCU\`subkey` 下的 REG_SZ,必要时建键。
fn set_reg_sz(subkey: &str, name: &str, data: &str) -> Result<(), String> {
    let subkey_w = to_wide(subkey);
    let name_w = to_wide(name);
    let data_w = to_wide(data);
    let data_bytes = (data_w.len() * std::mem::size_of::<u16>()) as u32;

    // SAFETY: 三个指针都指向本帧存活的 NUL 结尾 UTF-16 缓冲;
    // RegSetKeyValueW 在返回前复制数据,并按需创建中间键。
    let status = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            subkey_w.as_ptr(),
            name_w.as_ptr(),
            REG_SZ,
            data_w.as_ptr().cast(),
            data_bytes,
        )
    };
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(format!(
            "RegSetKeyValueW({name}) failed with status {status}"
        ))
    }
}

fn to_wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(Some(0)).collect()
}

// ─── 任务栏闪烁(FlashWindowEx 直调) ───────────────────────────────────

/// 闪烁直到窗口回到前台(`FLASHW_TIMERNOFG`);对已经在前台的窗口无可见
/// 效果,幂等静默。
/// 终端 BEL 的系统响声；`MessageBeep` 异步排队，调用立即返回。
pub(super) fn bell() {
    use windows_sys::Win32::System::Diagnostics::Debug::MessageBeep;
    use windows_sys::Win32::UI::WindowsAndMessaging::MB_OK;

    // SAFETY: 无指针参数；系统默认提示音，失败只丢失一次响声。
    unsafe {
        MessageBeep(MB_OK);
    }
}

pub(super) fn flash(hwnd: isize) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FLASHW_ALL, FLASHW_TIMERNOFG, FLASHWINFO, FlashWindowEx,
    };

    let info = FLASHWINFO {
        cbSize: std::mem::size_of::<FLASHWINFO>() as u32,
        hwnd: hwnd as _,
        dwFlags: FLASHW_ALL | FLASHW_TIMERNOFG,
        uCount: 0,
        dwTimeout: 0,
    };
    // SAFETY: 结构体字段全部按 Win32 布局初始化;调用不保留指针。
    unsafe {
        FlashWindowEx(&info);
    }
}

#[cfg(test)]
mod windows_tests {
    use super::*;

    fn request() -> Request {
        Request {
            title: "标题".into(),
            body: "正文".into(),
            open: None,
            actions: Vec::new(),
        }
    }

    /// Toast 图标只认 exe 旁的母版布局，不再探测历史散落文件。
    #[test]
    fn toast_icon_only_uses_the_packaged_master_layout() {
        let candidates = icon_candidates(Some(Path::new("C:/Program Files/slTerminal")));
        assert_eq!(
            candidates,
            vec![PathBuf::from(
                "C:/Program Files/slTerminal/assets/app-icon.png"
            )]
        );
        assert!(icon_candidates(None).is_empty());
    }

    /// 控制字符与 XML 标记不能破坏文档;换行保留由上层 clamp 折叠。
    #[test]
    fn terminal_controls_and_markup_cannot_break_the_toast_document() {
        assert_eq!(
            escape("<tool>\u{1b}\u{0}\"&'"),
            "&lt;tool&gt;&quot;&amp;&apos;"
        );
    }

    /// XML 1.0 非法码点必须被过滤，边界合法码点必须保留。
    #[test]
    fn escape_filters_illegal_xml_code_points() {
        assert_eq!(
            escape("a\u{FFFE}b\u{FFFF}c\u{0}d\u{B}e"),
            "abcde",
            "非法 XML 1.0 字符不得进入 toast 文档"
        );
        assert_eq!(escape("\t\n\r"), "\t\n\r");
        assert_eq!(escape("\u{FFFD}\u{10000}"), "\u{FFFD}\u{10000}");
    }

    /// worker 关闭必须回收线程；关闭后再次投递能够重建新 worker。
    #[test]
    fn worker_shutdown_joins_and_can_restart() {
        let slot = Mutex::new(None);
        let processed = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (started_tx, started_rx) = mpsc::channel();
        let mut starts = 0usize;
        let mut start = || {
            starts += 1;
            let started = started_tx.clone();
            let processed = std::sync::Arc::clone(&processed);
            Worker::start(move |receiver| {
                let _ = started.send(());
                for _ in receiver {
                    processed.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
            })
        };
        enqueue_to(&slot, request(), &mut start);
        started_rx.recv().unwrap();
        shutdown_slot(&slot);
        assert_eq!(
            processed.load(std::sync::atomic::Ordering::Relaxed),
            1,
            "关闭必须排空已入队请求并 join"
        );
        assert!(slot.lock().unwrap().is_none());

        enqueue_to(&slot, request(), &mut start);
        started_rx.recv().unwrap();
        shutdown_slot(&slot);
        assert_eq!(starts, 2, "关闭后再次投递必须重建 worker");
        assert_eq!(processed.load(std::sync::atomic::Ordering::Relaxed), 2);
    }

    /// duration 槽:Default 不写属性，Short/Long 映射到 WinRT 合法值。
    #[test]
    fn notification_duration_maps_to_winrt_values() {
        assert_eq!(duration_attribute(NotificationDuration::Default), None);
        assert_eq!(
            duration_attribute(NotificationDuration::Short),
            Some("short")
        );
        assert_eq!(duration_attribute(NotificationDuration::Long), Some("long"));
    }

    /// 非 Default 才注入 duration;标题/正文/动作按钮顺序稳定。
    #[test]
    fn xml_injects_duration_only_when_configured() {
        let document = xml(&request(), NotificationDuration::Default, None);
        assert!(document.starts_with("<toast><visual>"));
        assert!(!document.contains("duration="));
        assert!(document.contains("<text>标题</text><text>正文</text>"));

        let short = xml(&request(), NotificationDuration::Short, None);
        assert!(short.starts_with("<toast duration=\"short\"><visual>"));
        let long = xml(&request(), NotificationDuration::Long, None);
        assert!(long.starts_with("<toast duration=\"long\"><visual>"));
    }

    /// 动作按钮最多 5 个,arguments 序号与回调下标一致。
    #[test]
    fn xml_limits_actions_and_numbers_their_arguments() {
        let mut request = request();
        request.actions = (0..7)
            .map(|index| ToastAction {
                label: format!("选项{index}"),
                activate: std::sync::Arc::new(|| {}),
            })
            .collect();
        let document = xml(&request, NotificationDuration::Default, None);
        assert_eq!(document.matches("<action ").count(), 5);
        assert!(document.contains("arguments=\"choice-4\""));
        assert!(!document.contains("choice-5"));
    }
}
