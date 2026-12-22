//! 更新检查与下载共用的 HTTP 客户端与代理解析。
//!
//! 1. Windows 系统代理:读注册表并自行解析,不交给 ureq 的
//!    `win-system-proxy`——它把 `socks=` 条目也拼成 `http://`,会对 SOCKS
//!    端口说 HTTP;
//! 2. 代理环境变量(`ALL_PROXY`/`HTTPS_PROXY`/`HTTP_PROXY`,含 `NO_PROXY`):
//!    复用 ureq 的 `Proxy::try_from_env()`。
//!
//! 更新器没有独立的手动代理设置,也不借用终端或 SSH 的代理偏好。注册表
//! 读取只发生在后台请求开始时,不改变其他请求。排除规则交给 ureq 的同一
//! 实现,重定向到下载 CDN 时也会重新判断。
//!
//! 双超时纪律:总时限归调用方(检查 10s / 下载 15min),连接单独限 30s;
//! `https_only` 恒开——更新元数据与安装包只允许 HTTPS 官方源。

use std::time::Duration;

use ureq::{Proxy, ProxyProtocol};

#[cfg(test)]
#[path = "update_proxy/test_support.rs"]
pub(crate) mod test_support;

/// 解析更新请求应使用的代理;没有可用代理时返回 `None`(直连)。
pub(crate) fn resolve(target_url: &str) -> Option<Proxy> {
    resolve_with_system(system_proxy(target_url), Proxy::try_from_env)
}

/// 系统代理投影 → 目标协议的 URL 与例外表；解析归 `platform::system_proxy`。
fn system_proxy(target_url: &str) -> Option<(String, Vec<String>)> {
    let proxy = crate::platform::system_proxy::read()?;
    let (url, no_proxy) = proxy.for_scheme(target_scheme(target_url))?;
    Some((url.to_owned(), no_proxy.to_vec()))
}

/// 系统代理优先,解析失败再回退环境变量;两者都没有则直连。
fn resolve_with_system(
    system: Option<(String, Vec<String>)>,
    environment: impl FnOnce() -> Option<Proxy>,
) -> Option<Proxy> {
    system
        .and_then(|(url, no_proxy)| proxy_from_url(&url, &no_proxy).ok())
        .or_else(environment)
}

/// 每项更新操作拥有独立的有界客户端,复用现有后台线程,不新增常驻服务。
pub(crate) fn agent(target_url: &str, timeout: Duration) -> ureq::Agent {
    ureq::config::Config::builder()
        .proxy(resolve(target_url))
        .timeout_global(Some(timeout))
        // 连接限时 30 秒,正文保留调用方的总时限:ureq 3.x 的 recv_response
        // 时限也会延续到正文,不能把大文件截在 30 秒。
        .timeout_connect(Some(Duration::from_secs(30)))
        .https_only(true)
        .build()
        .new_agent()
}

/// 网络错误用稳定类别解释;不把代理 URL、认证信息或 CDN 查询串拼进日志/状态。
pub(crate) fn error_text(error: ureq::Error) -> String {
    use std::io::ErrorKind;

    use ureq::Error;

    match error {
        Error::HostNotFound => "更新服务器域名解析失败".to_owned(),
        Error::Tls(_) | Error::Rustls(_) | Error::TlsRequired => {
            "更新服务器 TLS 校验失败".to_owned()
        }
        Error::Timeout(_) => "更新请求超时".to_owned(),
        Error::Io(ref io) if io.kind() == ErrorKind::ConnectionRefused => {
            "更新服务器拒绝连接".to_owned()
        }
        Error::Io(ref io) if io.kind() == ErrorKind::TimedOut => "更新请求超时".to_owned(),
        Error::Io(ref io)
            if matches!(
                io.kind(),
                ErrorKind::ConnectionReset | ErrorKind::UnexpectedEof | ErrorKind::BrokenPipe
            ) =>
        {
            "更新下载中断".to_owned()
        }
        Error::ConnectProxyFailed(_) | Error::InvalidProxyUrl => "更新代理不可用".to_owned(),
        Error::StatusCode(status) => format!("更新服务器返回 HTTP {status}"),
        _ => "更新网络请求失败".to_owned(),
    }
}

/// 由代理 URL 与 no-proxy 列表构造 `ureq::Proxy`。不走 `Proxy::new`,因为
/// 它没有附加 no-proxy 列表的入口;带认证信息时按 ureq 的约定原样传递。
fn proxy_from_url(url: &str, no_proxy: &[String]) -> Result<Proxy, ureq::Error> {
    let uri: ureq::http::Uri = url.parse().map_err(|_| ureq::Error::InvalidProxyUrl)?;
    let authority = uri.authority().ok_or(ureq::Error::InvalidProxyUrl)?;

    let protocol = ProxyProtocol::try_from(uri.scheme_str().unwrap_or("http"))?;
    let mut builder = Proxy::builder(protocol).host(authority.host());
    // 不设置端口时让 ureq 使用协议默认端口。
    if let Some(port) = authority.port_u16() {
        builder = builder.port(port);
    }

    let (username, password) = match authority.as_str().split_once('@') {
        Some((userinfo, _)) => {
            let mut parts = userinfo.splitn(2, ':');
            (parts.next().unwrap_or(""), parts.next())
        }
        None => ("", None),
    };
    if !username.is_empty() {
        builder = builder.username(username);
        if let Some(password) = password {
            builder = builder.password(password);
        }
    }

    for entry in no_proxy {
        builder = builder.no_proxy(entry.as_str());
    }

    builder.build()
}

fn target_scheme(target_url: &str) -> &str {
    target_url
        .split_once("://")
        .map_or("http", |(scheme, _)| scheme)
}

#[cfg(test)]
mod update_proxy_tests {
    use super::{proxy_from_url, resolve_with_system};
    use ureq::Proxy;

    #[test]
    fn protocol_entries_preserve_explicit_schemes_and_authentication() {
        for (server, expected) in [
            (
                "https=http://user:secret@proxy.local:7890",
                "http://user:secret@proxy.local:7890",
            ),
            (
                "HTTPS=socks5h://[::1]:1080;http=proxy.local",
                "socks5h://[::1]:1080",
            ),
            (
                "socks=socks5h://proxy.local:1080;",
                "socks5h://proxy.local:1080",
            ),
        ] {
            let url = crate::platform::system_proxy::parse(server, "")
                .expect("协议条目必须是合法 ProxyServer")
                .for_scheme("https")
                .expect("https 目标必须有代理")
                .0
                .to_owned();
            assert_eq!(url, expected);
            assert!(proxy_from_url(&url, &[]).is_ok());
        }
    }

    #[test]
    fn missing_or_invalid_system_proxy_falls_back_to_environment_then_direct() {
        for system in [None, Some(("ftp://proxy.local".into(), vec![]))] {
            let proxy =
                resolve_with_system(system.clone(), || Proxy::new("http://env.local:8080").ok())
                    .unwrap();
            assert_eq!(proxy.host(), "env.local");
            assert!(resolve_with_system(system, || None).is_none());
        }
    }

    #[test]
    fn download_client_preserves_the_body_budget_and_requires_https() {
        let budget = std::time::Duration::from_secs(15 * 60);
        let client = super::agent("https://github.com", budget);
        let timeouts = client.config().timeouts();
        assert_eq!(timeouts.global, Some(budget));
        // recv_response 时限同样会限住流式正文,故只留总时限。
        assert_eq!(timeouts.recv_response, None);
        assert_eq!(timeouts.recv_body, None);
        assert!(client.config().https_only());
    }

    #[test]
    fn network_error_text_is_closed_and_never_echoes_transport_details() {
        use ureq::Error;

        assert_eq!(
            super::error_text(Error::HostNotFound),
            "更新服务器域名解析失败"
        );
        assert_eq!(
            super::error_text(Error::StatusCode(503)),
            "更新服务器返回 HTTP 503"
        );
        assert_eq!(super::error_text(Error::InvalidProxyUrl), "更新代理不可用");
        let secret = "sk-test-proxy";
        let error = Error::Io(std::io::Error::new(
            std::io::ErrorKind::ConnectionRefused,
            secret,
        ));
        assert_eq!(super::error_text(error), "更新服务器拒绝连接");
    }
}
