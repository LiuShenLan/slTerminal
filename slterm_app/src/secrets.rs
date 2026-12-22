//! 凭据域门面。
//!
//! 三层:
//! - [`SecretBytes`]:出域句柄,`Zeroizing` 即用即焚,`Debug` 只报长度;
//! - 三原语门面 [`store_generic_secret`]/[`load_generic_secret`]/
//!   [`delete_generic_secret`]:任何域消费凭据管理器只经此入口,禁止旁路
//!   直调 Win32 或 `platform::credentials`;
//! - [`WindowsCredentialStore`]:[`CredentialStore`] 消费 trait 的真实后端。
//!
//! 纪律:
//! - 凭据值出域即包 [`SecretBytes`],即用即焚;不提供 `String`/`Vec<u8>`
//!   裸载体。
//! - 明文永不进入任何元数据文件或日志;`Debug` 只报长度。
//! - target 命名空间归调用方,本层不解释 id 语义。

use std::fmt;
use std::io;

use zeroize::Zeroizing;

use crate::platform::credentials;

/// 出域密文句柄:Drop 时擦除字节。
///
/// 只借出 `&[u8]`;转字符串时先校验 UTF-8 再复制进新的 `Zeroizing<String>`,
/// 原句柄仍按 Drop 语义擦除,拒绝路径不产生新的明文载体。
pub(crate) struct SecretBytes(Zeroizing<Vec<u8>>);

#[allow(dead_code)] // 消费点 = 请求头组装 / 凭据后端;本模块由用例锁定语义。
impl SecretBytes {
    pub(crate) fn new(bytes: Vec<u8>) -> Self {
        Self(Zeroizing::new(bytes))
    }

    pub(crate) fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// 以本凭据为密钥计算 HMAC-SHA256；明文不离开句柄。
    pub(crate) fn hmac_sha256(&self, data: &[u8]) -> [u8; 32] {
        use sha2::{Digest as _, Sha256};

        let key = self.0.as_slice();
        let mut normalized = [0_u8; 64];
        if key.len() > 64 {
            normalized[..32].copy_from_slice(&Sha256::digest(key));
        } else {
            normalized[..key.len()].copy_from_slice(key);
        }
        let mut inner_pad = [0x36_u8; 64];
        let mut outer_pad = [0x5c_u8; 64];
        for index in 0..64 {
            inner_pad[index] ^= normalized[index];
            outer_pad[index] ^= normalized[index];
        }
        let mut inner = Sha256::new();
        inner.update(inner_pad);
        inner.update(data);
        let inner_digest = inner.finalize();
        let mut outer = Sha256::new();
        outer.update(outer_pad);
        outer.update(inner_digest);
        outer.finalize().into()
    }

    /// 凭据是否合法 UTF-8；不构造明文载体。
    pub(crate) fn is_valid_utf8(&self) -> bool {
        std::str::from_utf8(&self.0).is_ok()
    }

    /// UTF-8 校验并入出域句柄;空值或非法字节返回 `None`,不构造字符串。
    pub(crate) fn into_string(self) -> Option<Zeroizing<String>> {
        if self.0.is_empty() || std::str::from_utf8(self.as_bytes()).is_err() {
            return None;
        }
        // 已通过校验,`from_utf8` 不会失败;字符串本体由 Zeroizing 持有。
        String::from_utf8(self.0.to_vec()).ok().map(Zeroizing::new)
    }
}

impl fmt::Debug for SecretBytes {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // 只报长度:调试输出同样不得泄露凭据。
        formatter
            .debug_struct("SecretBytes")
            .field("len", &self.0.len())
            .finish()
    }
}

/// 凭据域唯一入口:非 SSH 功能消费凭据管理器只经此门面,禁止旁路直调
/// Win32 或 `platform::credentials` 之外的第二封装。
///
/// Keeping the target namespace at the caller makes the secret store reusable
/// without duplicating Windows API code or ever exposing the value to UI state.
pub(crate) fn store_generic_secret(target: &str, secret: &[u8]) -> io::Result<()> {
    credentials::store(target, secret)
}

/// 读取凭据并立即包成出域句柄;不存在返回 `Ok(None)`。
pub(crate) fn load_generic_secret(target: &str) -> io::Result<Option<SecretBytes>> {
    credentials::load(target).map(|secret| {
        secret
            .filter(|bytes| !bytes.is_empty())
            .map(SecretBytes::new)
    })
}

/// 删除凭据;不存在视为成功(幂等)。
pub(crate) fn delete_generic_secret(target: &str) -> io::Result<()> {
    credentials::delete(target)
}

/// 凭据后端消费接口(三原语的应用层投影)。
///
/// 生产实现 = [`WindowsCredentialStore`];测试经注入 mock 验证三原语与错误边界。
pub(crate) trait CredentialStore {
    fn load(&self, target: &str) -> io::Result<Option<SecretBytes>>;
    fn store(&self, target: &str, secret: &[u8]) -> io::Result<()>;
    fn delete(&self, target: &str) -> io::Result<()>;

    #[allow(dead_code)] // 消费点 = 设置页凭据状态展示(后);本模块由 mock 用例锁定语义。
    fn exists(&self, target: &str) -> io::Result<bool> {
        Ok(self.load(target)?.is_some())
    }
}

/// [`CredentialStore`] 的真实后端:Windows 凭据管理器。
///
/// 所有原语经 [`store_generic_secret`]/[`load_generic_secret`]/
/// [`delete_generic_secret`] 门面落到 `platform::credentials`,本类型只做
/// 句柄化适配。
#[derive(Debug, Default)]
pub(crate) struct WindowsCredentialStore;

impl CredentialStore for WindowsCredentialStore {
    fn load(&self, target: &str) -> io::Result<Option<SecretBytes>> {
        load_generic_secret(target)
    }

    fn store(&self, target: &str, secret: &[u8]) -> io::Result<()> {
        store_generic_secret(target, secret)
    }

    fn delete(&self, target: &str) -> io::Result<()> {
        delete_generic_secret(target)
    }
}

#[cfg(test)]
mod secrets_tests {
    use super::*;
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn secret_bytes_borrow_string_and_debug_do_not_leak() {
        let secret = SecretBytes::new(b"sk-test-value".to_vec());
        assert_eq!(secret.as_bytes(), b"sk-test-value");
        assert!(!secret.is_empty());
        let debug = format!("{secret:?}");
        assert!(debug.contains("len"));
        assert!(!debug.contains("sk-test-value"));
        let text = secret.into_string().expect("utf-8 secret");
        assert_eq!(text.as_str(), "sk-test-value");
    }

    #[test]
    fn empty_secret_is_not_a_usable_handle_value() {
        assert!(SecretBytes::new(Vec::new()).is_empty());
        assert!(SecretBytes::new(Vec::new()).into_string().is_none());
    }

    // ---- 组件往返:真实 Windows 凭据管理器(隔离 target + Drop 清理) ----

    /// 测试 target 专用前缀:每次运行唯一,绝不触碰用户真实凭据。
    fn unique_test_target(label: &str) -> String {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("系统时钟早于 UNIX_EPOCH")
            .as_nanos();
        format!("Slterm/Test/{label}-{}-{nanos}", std::process::id())
    }

    /// 用例结束(含 panic 展开)清理测试 target,不污染用户凭据库。
    struct CredentialCleanup(String);

    impl Drop for CredentialCleanup {
        fn drop(&mut self) {
            let _ = delete_generic_secret(&self.0);
        }
    }

    // ---- 内存后端:trait 注入契约(不依赖操作系统状态) ----

    #[derive(Default)]
    struct MemoryCredentialStore {
        entries: Mutex<HashMap<String, Vec<u8>>>,
    }

    impl CredentialStore for MemoryCredentialStore {
        fn load(&self, target: &str) -> io::Result<Option<SecretBytes>> {
            Ok(self
                .entries
                .lock()
                .expect("内存凭据锁")
                .get(target)
                .cloned()
                .map(SecretBytes::new))
        }

        fn store(&self, target: &str, secret: &[u8]) -> io::Result<()> {
            self.entries
                .lock()
                .expect("内存凭据锁")
                .insert(target.to_owned(), secret.to_vec());
            Ok(())
        }

        fn delete(&self, target: &str) -> io::Result<()> {
            self.entries.lock().expect("内存凭据锁").remove(target);
            Ok(())
        }
    }

    // ---- 凭据域边界(类型层):凭据域外不得暴露 token 裸载体 ----

    /// 凭据语义的读取函数名;这些函数在凭据域外只允许返回
    /// `SecretBytes` 句柄(或包着它的 `Option`/`io::Result`)。
    const CREDENTIAL_LOADERS: [&str; 9] = [
        "load_api_key",
        "load_generic_secret",
        "load_secret",
        "read_secret",
        "credential_load",
        "load_credential",
        "load_or_create_credential",
        "load_credential_at",
        "load_or_create_at",
    ];

    /// OS 原始字节层:设计上允许 `Vec<u8>` 出域,由 `secrets` 门面立即
    /// 句柄化;业务模块不在白名单内。
    const OS_BYTES_LAYER: [&str; 2] =
        ["platform/credentials.rs", "platform/credentials/windows.rs"];

    fn collect_rust_sources(root: &Path, files: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(root).expect("读取源码目录") {
            let path = entry.expect("源码目录项").path();
            if path.is_dir() {
                collect_rust_sources(&path, files);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                files.push(path);
            }
        }
    }

    fn signature_text(source: &str, start: usize) -> &str {
        let rest = &source[start..];
        let end = rest.find(['{', ';']).unwrap_or(rest.len());
        &rest[..end]
    }

    // ---- SecretBytes::as_bytes 借出白名单 ----

    /// 允许借出 SecretBytes 字节的调用点:凭据域内部、单实例移交凭据校验/写入,
    /// 以及 server 在首包认证时的常量时间比较;新增请求组装点须先登记凭据域边界。
    const AS_BYTES_WHITELIST: [&str; 4] = [
        "secrets.rs",
        "single_instance/credentials.rs",
        "single_instance/server.rs",
        // 套餐 Token 保存：句柄直接交给凭据后端，未在业务层借用明文。
        "app_shell/app_root/settings_plan_balance.rs",
    ];

    /// 取 `:` 前的标识符(用于识别 SecretBytes 绑定)。
    fn identifier_before(text: &str, end: usize) -> Option<&str> {
        let prefix = text[..end].trim_end();
        let start = prefix
            .char_indices()
            .rev()
            .find(|(_, character)| !(character.is_ascii_alphanumeric() || *character == '_'))
            .map(|(index, character)| index + character.len_utf8())
            .unwrap_or(0);
        let name = &prefix[start..];
        (!name.is_empty()).then_some(name)
    }

    /// 文件中以 SecretBytes 类型绑定的变量名:形参(`name: &SecretBytes`)、
    /// 构造(`let name = SecretBytes::new`)与凭据读取函数返回值。
    fn secret_bytes_bindings(source: &str) -> Vec<String> {
        const LOADERS: [&str; 8] = [
            "SecretBytes::new",
            "load_api_key",
            "load_generic_secret",
            "load_secret",
            "load_credential",
            "load_or_create_credential",
            "load_credential_at",
            "load_or_create_at",
        ];
        let mut names = Vec::new();
        for line in source.lines() {
            for pattern in [": &SecretBytes", ": SecretBytes"] {
                for (start, _) in line.match_indices(pattern) {
                    if let Some(name) = identifier_before(line, start) {
                        names.push(name.to_owned());
                    }
                }
            }
        }
        // 逐语句遍历全部 let；条件 let 不与块内后续 loader 错配。
        for statement in source.split(';') {
            for (let_index, _) in statement.match_indices("let ") {
                let rest = statement[let_index + "let ".len()..].trim_start();
                let rest = rest.strip_prefix("mut ").unwrap_or(rest);
                let name: String = rest
                    .chars()
                    .take_while(|character| character.is_ascii_alphanumeric() || *character == '_')
                    .collect();
                if name.is_empty() {
                    continue;
                }
                let after_name = &rest[name.len()..];
                let Some(equal) = after_name.find('=') else {
                    continue;
                };
                let pattern_tail = after_name[..equal].trim();
                // 仅接受简单标识符及可选类型标注，跳过解构模式。
                if !pattern_tail.is_empty() && !pattern_tail.starts_with(':') {
                    continue;
                }
                // 只查当前绑定等号后的 RHS；嵌套块归其内部 let 自行处理。
                let rhs = after_name[equal + 1..]
                    .split('{')
                    .next()
                    .unwrap_or_default();
                if LOADERS.iter().any(|loader| rhs.contains(loader)) {
                    names.push(name);
                }
            }
        }
        names.sort();
        names.dedup();
        names
    }

    /// 与全仓扫描相同的简单标识符借出判定；输入视作非白名单消费文件。
    fn detected_simple_borrows(source: &str) -> Vec<String> {
        secret_bytes_bindings(source)
            .into_iter()
            .map(|binding| format!("{binding}.as_bytes()"))
            .filter(|needle| source.contains(needle))
            .collect()
    }

    #[test]
    fn secret_bytes_borrow_scan_catches_direct_multiline_and_block_loaders() {
        for source in [
            "\nlet secret = load_credential_at(&root, &store)?;\nsecret.as_bytes();\n",
            "\nlet secret =\n    load_or_create_at(&root, &store)?;\nsecret.as_bytes();\n",
            "\nif let Some(value) = value {\n    let secret = load_credential_at(&root, &store)?;\n    secret.as_bytes();\n}\n",
            "\nif let Some(value) = value {\n    let secret =\n        load_or_create_at(&root, &store)?;\n    secret.as_bytes();\n}\n",
            "\nwhile let Some(value) = values.next() {\n    let secret = load_credential_at(&root, &store)?;\n    secret.as_bytes();\n}\n",
            "\nwhile let Some(value) = values.next() {\n    let secret =\n        load_or_create_at(&root, &store)?;\n    secret.as_bytes();\n}\n",
        ] {
            assert_eq!(
                detected_simple_borrows(source),
                vec!["secret.as_bytes()".to_owned()]
            );
        }
    }

    // ---- 凭据域门禁:platform::credentials 仅 secrets 门面可达 ----

    // ---- 凭据域边界(日志层):任何日志不得插值 token ----

    static CAPTURED_LOGS: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());
    static CAPTURE_LOGGER: CaptureLogger = CaptureLogger;

    struct CaptureLogger;

    impl log::Log for CaptureLogger {
        fn enabled(&self, _metadata: &log::Metadata<'_>) -> bool {
            true
        }

        fn log(&self, record: &log::Record<'_>) {
            CAPTURED_LOGS
                .lock()
                .expect("日志捕获锁")
                .push((record.target().to_owned(), record.args().to_string()));
        }

        fn flush(&self) {}
    }

    struct FailingCredentialStore;

    impl CredentialStore for FailingCredentialStore {
        fn load(&self, _target: &str) -> io::Result<Option<SecretBytes>> {
            Err(io::Error::other("credential backend denied"))
        }

        fn store(&self, _target: &str, _secret: &[u8]) -> io::Result<()> {
            Err(io::Error::other("credential backend denied"))
        }

        fn delete(&self, _target: &str) -> io::Result<()> {
            Err(io::Error::other("credential backend denied"))
        }
    }
}
