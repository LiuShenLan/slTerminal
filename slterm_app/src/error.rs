//! 通用错误类型(`slterm_app::error`,全 crate 共享)。
//!
//! 最小面:io / pty / gpui 三包。新增变体先在类型锚点表登记归属,
//! 禁领域各自另立 envelope。
//!
//! 安全不变量：信封的 Display/Debug/source 链不得泄漏凭据值；外部与底层
//! 错误文本在构造期统一经诊断脱敏规则收敛为 [`RedactedError`]，领域内部
//! 失败只接受静态封闭文案。

use std::fmt;

/// 已脱敏的底层错误载体：只保存错误类别与脱敏后的消息，不保留原始
/// source 链，避免 Debug/source 再次带出凭据、代理认证信息或正文。
#[derive(Clone, PartialEq, Eq)]
pub struct RedactedError {
    kind: Option<std::io::ErrorKind>,
    message: String,
}

impl RedactedError {
    fn from_message(kind: Option<std::io::ErrorKind>, message: impl fmt::Display) -> Self {
        Self {
            kind,
            message: crate::diagnostics::redact(&message.to_string()),
        }
    }

    /// 底层 I/O 错误类别（自定义错误为部分变体有值）。
    pub fn kind(&self) -> Option<std::io::ErrorKind> {
        self.kind
    }

    /// 脱敏后的错误文本。
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for RedactedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl fmt::Debug for RedactedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RedactedError")
            .field("kind", &self.kind)
            .field("message", &self.message)
            .finish()
    }
}

impl std::error::Error for RedactedError {}

impl From<std::io::Error> for RedactedError {
    fn from(error: std::io::Error) -> Self {
        Self::from_message(Some(error.kind()), &error)
    }
}

impl From<anyhow::Error> for RedactedError {
    fn from(error: anyhow::Error) -> Self {
        // 只保留顶层脱敏文本；anyhow 因果链与原始 source 不再进入信封。
        Self::from_message(None, &error)
    }
}

/// 应用级错误 envelope。
pub enum AppError {
    /// 平台/文件 I/O 失败;启动参数非法也走此包(`ErrorKind::InvalidInput`)。
    Io(RedactedError),
    /// 终端会话(PTY)启动失败。载体即 io,独立变体让调用点语义可区分
    /// (spawn 失败 vs 普通文件读写失败的报告路径不同)。
    Pty(RedactedError),
    /// GPUI 开窗/消息循环失败。
    Gpui(RedactedError),
    /// 领域内部失败(plan_balance 查询/解析等)。只接受静态封闭文案,
    /// 禁止携带凭据值(红线)。
    Unknown(&'static str),
}

impl fmt::Debug for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => f.debug_tuple("Io").field(error).finish(),
            Self::Pty(error) => f.debug_tuple("Pty").field(error).finish(),
            Self::Gpui(error) => f.debug_tuple("Gpui").field(error).finish(),
            Self::Unknown(message) => f
                .debug_tuple("Unknown")
                .field(&crate::diagnostics::redact(message))
                .finish(),
        }
    }
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "io error: {error}"),
            Self::Pty(error) => write!(f, "pty error: {error}"),
            Self::Gpui(error) => write!(f, "gpui error: {error}"),
            Self::Unknown(message) => {
                write!(f, "unknown error: {}", crate::diagnostics::redact(message))
            }
        }
    }
}

impl std::error::Error for AppError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) | Self::Pty(error) | Self::Gpui(error) => Some(error),
            Self::Unknown(_) => None,
        }
    }
}

impl From<std::io::Error> for AppError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error.into())
    }
}

impl From<anyhow::Error> for AppError {
    fn from(error: anyhow::Error) -> Self {
        Self::Gpui(error.into())
    }
}

impl AppError {
    /// I/O 错误包（构造期脱敏）。
    pub fn io(error: std::io::Error) -> Self {
        Self::Io(error.into())
    }

    /// PTY 错误包（构造期脱敏）。
    pub fn pty(error: std::io::Error) -> Self {
        Self::Pty(error.into())
    }

    /// GPUI 错误包（构造期脱敏，保留 anyhow 因果链的脱敏文本）。
    pub fn gpui(error: anyhow::Error) -> Self {
        Self::Gpui(error.into())
    }
}

#[cfg(test)]
mod error_tests {
    use super::*;

    const CREDENTIAL: &str = "sk-test-secret-value-1234567890";
    const HEX_TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn assert_sanitized(error: &AppError, secret: &str) {
        let display = error.to_string();
        let debug = format!("{error:?}");
        assert!(!display.contains(secret), "Display 泄漏凭据: {display}");
        assert!(!debug.contains(secret), "Debug 泄漏凭据: {debug}");
        if let Some(source) = std::error::Error::source(error) {
            let source_display = source.to_string();
            let source_debug = format!("{source:?}");
            assert!(
                !source_display.contains(secret),
                "source Display 泄漏凭据: {source_display}"
            );
            assert!(
                !source_debug.contains(secret),
                "source Debug 泄漏凭据: {source_debug}"
            );
            assert!(
                std::error::Error::source(source).is_none(),
                "脱敏载体不得再暴露原始 source 链"
            );
        }
    }

    #[test]
    fn display_names_the_package_and_carries_the_cause() {
        let io = AppError::io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "bad flag",
        ));
        assert_eq!(io.to_string(), "io error: bad flag");
        let pty = AppError::pty(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "no shell",
        ));
        assert_eq!(pty.to_string(), "pty error: no shell");
        let gpui = AppError::gpui(anyhow::anyhow!("no display"));
        assert_eq!(gpui.to_string(), "gpui error: no display");
        for error in [io, pty, gpui] {
            assert!(std::error::Error::source(&error).is_some());
        }
    }

    /// 领域内部失败包:只接受静态封闭文案,无底层 source。
    #[test]
    fn unknown_package_carries_the_domain_message_without_a_source() {
        let error = AppError::Unknown("套餐 kimi 查询失败: HTTP 500");
        assert_eq!(
            error.to_string(),
            "unknown error: 套餐 kimi 查询失败: HTTP 500"
        );
        assert!(std::error::Error::source(&error).is_none());
    }

    #[test]
    fn io_errors_convert_into_the_io_package() {
        let error: AppError = std::io::Error::other("x").into();
        assert!(matches!(error, AppError::Io(_)));
    }

    /// 凭据、裸 64hex 与 anyhow 因果链在 Display/Debug/source 链中都必须脱敏。
    #[test]
    fn error_envelopes_redact_credentials_across_display_debug_and_source() {
        for secret in [CREDENTIAL, HEX_TOKEN] {
            let io = AppError::io(std::io::Error::other(format!(
                "connect failed with {secret}"
            )));
            assert_sanitized(&io, secret);

            let pty = AppError::pty(std::io::Error::other(format!(
                "spawn failed for token {secret}"
            )));
            assert_sanitized(&pty, secret);

            let anyhow_error =
                anyhow::anyhow!("outer failure").context(format!("request body {secret}"));
            let gpui = AppError::gpui(anyhow_error);
            assert_sanitized(&gpui, secret);

            let proxy = AppError::io(std::io::Error::other(
                "proxy http://user:secret@proxy.local:7890 failed",
            ));
            assert!(!proxy.to_string().contains("secret"));
            assert!(!format!("{proxy:?}").contains("secret"));

            let unknown = AppError::Unknown(secret);
            assert_sanitized(&unknown, secret);
        }
    }

    /// anyhow 因果链与底层原始文本不进入信封，避免原始请求正文外泄。
    #[test]
    fn anyhow_chain_and_raw_body_never_enter_error_envelope() {
        let error = AppError::gpui(
            anyhow::anyhow!("raw response body secret-payload").context("request failed"),
        );
        let rendered = format!("{error} {error:?}");
        assert!(rendered.contains("request failed"));
        assert!(
            !rendered.contains("raw response body") && !rendered.contains("secret-payload"),
            "因果链不得进入信封: {rendered}"
        );
    }

    /// 脱敏后仍保留错误类别，便于调用方区分错误性质。
    #[test]
    fn redacted_io_error_preserves_kind() {
        let error = AppError::io(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("denied for {CREDENTIAL}"),
        ));
        let AppError::Io(redacted) = &error else {
            panic!("must stay io");
        };
        assert_eq!(redacted.kind(), Some(std::io::ErrorKind::PermissionDenied));
        assert!(!redacted.message().contains(CREDENTIAL));
    }
}
