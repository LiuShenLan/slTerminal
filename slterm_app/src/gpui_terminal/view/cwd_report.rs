//! 目录元数据落地:只消费标准 OSC 7 / 9;9 上报，不改写上报的文件系统路径本身。

use slterm_terminal::event::Event;

/// 从事件里摘目录；只有标准目录上报通道，标题事件不再携带目录。
/// 返回是否真的变了。
pub(super) fn apply(current: &mut String, event: &Event) -> bool {
    let Event::CwdReport { cwd, trusted: true } = event else {
        return false;
    };
    let path = cwd.as_str();
    if path.chars().any(char::is_control)
        || !(path.starts_with('/') || std::path::Path::new(path).is_absolute())
        || current.as_str() == path
    {
        return false;
    }
    current.clear();
    current.push_str(path);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(cwd: &str) -> Event {
        Event::CwdReport {
            cwd: cwd.to_owned(),
            trusted: true,
        }
    }

    /// 标准目录上报是唯一目录来源。
    #[test]
    fn osc7_reports_update_cwd() {
        let mut current = String::from("/old");
        assert!(apply(&mut current, &report("/srv/app")));
        assert_eq!(current, "/srv/app");
        assert!(!apply(&mut current, &report("/srv/app")));
    }

    /// 命令输出期间伪造的未受信目录报告不得改变 cwd。
    #[test]
    fn untrusted_reports_are_ignored() {
        let mut current = String::from("/old");
        assert!(!apply(
            &mut current,
            &Event::CwdReport {
                cwd: "/srv/forged".to_owned(),
                trusted: false,
            }
        ));
        assert_eq!(current, "/old");
    }

    /// 非法或带控制字符的目录不得落库。
    #[test]
    fn invalid_paths_are_rejected() {
        let mut current = String::from("/old");
        assert!(!apply(&mut current, &report("relative/path")));
        assert!(!apply(&mut current, &report("/bad\u{7}path")));
        assert_eq!(current, "/old");
    }

    /// 标题事件只作标题，不再被解释为目录信封。
    #[test]
    fn title_events_never_change_cwd() {
        for title in [
            concat!("SL", "TERM|/srv/app|main|claude"),
            "C:\\work\\app",
            "window title",
        ] {
            let mut current = String::from("/old");
            assert!(
                !apply(&mut current, &Event::Title(title.to_owned())),
                "标题事件不得改写目录: {title}"
            );
            assert_eq!(current, "/old");
        }
    }

    /// 旧标题协议不得回流到生产代码或测试。
    #[test]
    fn slterm_title_protocol_removed_from_production_and_tests() {
        for (name, source) in [
            ("view.rs", include_str!("../view.rs")),
            ("cwd_report.rs", include_str!("cwd_report.rs")),
            (
                "shell-integration.ps1",
                include_str!("../../../../slterm_terminal/src/tty/windows/shell-integration.ps1"),
            ),
        ] {
            // 源码扫描自身也不得出现旧协议字面量，用拼接避免自命中。
            assert!(
                !source.contains(concat!("SL", "TERM|")),
                "{name} 仍包含旧标题协议"
            );
        }
    }
}
