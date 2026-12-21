//! 平台适配层(Windows-only;unix/macOS 臂随定位约束消亡,不撒 cfg)。
//!
//! 业务 `#[cfg(windows)]` 仅允许出现在 slterm_terminal 的 pty 模块(硬约束 9);
//! 本层是 Windows 原生代码的直接落点,不再带平台分支。

// 凭据管理器通用封装:业务域只经 crate::secrets 门面消费。
pub(crate) mod animation;
pub(crate) mod close_dialog;
#[allow(dead_code)] // 生产消费点归凭据域;平台三原语由单元测试锁定。
pub(crate) mod credentials;
pub(crate) mod dialog_com;
pub mod dirs;
// 安装渠道门禁:外部托管渠道不参与自更新。
pub(crate) mod distribution;
#[allow(dead_code)] // 生产消费点归 AppRoot Document 打开任务。
pub(crate) mod document_paths;
/// DPAPI CurrentUser 加密原语；消费点归恢复点落盘。
#[allow(dead_code)]
pub(crate) mod dpapi;
pub(crate) mod elevation;
// 系统文件操作:回收站删除 + 系统处理器打开。
#[allow(dead_code)] // 生产消费归文件与 Git 阶段。
pub(crate) mod file_operations;
pub(crate) mod folder_dialog;
pub(crate) mod instance;
pub(crate) mod keyboard;
pub(crate) mod local_environment;
pub(crate) mod machine;
// 原生通知(AUMID 注册 + WinRT toast MTA worker)。
#[allow(dead_code)] // 通知展示由后续领域协调器接入。
pub(crate) mod notifications;
// 系统 locale 探测源文件(src/platform/locale.rs)经 `i18n::locale` 的
// `#[path]` 复编进查询核心;此处不再二次挂模块(独立合同 workspace 复编
// 同一份实现,不引入应用壳)。
pub(crate) mod process;
// 有界可取消子进程输出:git 读取的 3s/1MB 预算原语。
#[allow(dead_code)] // 消费点 = git::repository 的有界读取。
pub(crate) mod process_output;
pub(crate) mod process_snapshot;
pub(crate) mod project_paths;
// 另存为目标的原生选择；只在后台执行体调用。
pub(crate) mod save_dialog;
pub(crate) mod save_io;
// 系统关机/注销守卫：取消本次会话结束并转交统一关闭链。
pub(crate) mod session_end;
#[allow(dead_code)] // 登录启动设置归 Windows 与发布阶段。
pub(crate) mod startup;
// 系统代理单点：更新请求与终端子进程环境共用同一解析。
pub(crate) mod system_proxy;
pub(crate) mod window_icon;
pub(crate) mod window_menu;
pub(crate) mod window_min_size;
pub(crate) mod windows_integration;
// 安装器 handoff 的原生面:路径规范化/进程身份/helper 启动。
pub(crate) mod update_installation;
/// ASCII 大小写折叠单个 UTF-16 码元（保留孤立代理项原值）。
pub(crate) fn ascii_lower_u16(unit: u16) -> u16 {
    if (u16::from(b'A')..=u16::from(b'Z')).contains(&unit) {
        unit + (u16::from(b'a') - u16::from(b'A'))
    } else {
        unit
    }
}
