//! 词法路径键与覆盖判定：组件归一、忽略分隔符方向与末尾分隔符。

use super::{lexical_covers, lexical_key};
use std::path::Path;

/// 分隔符方向与末尾分隔符不产生不同键。
#[test]
fn lexical_keys_ignore_separator_direction_and_trailing_separators() {
    assert_eq!(
        lexical_key(Path::new("C:/Work/App/")),
        lexical_key(Path::new("C:/Work/App")),
        "末尾分隔符不得改变词法键"
    );
    if cfg!(windows) {
        assert_eq!(
            lexical_key(Path::new(r"C:\Work\App\")),
            lexical_key(Path::new("C:/Work/App")),
            "Windows 反斜杠与正斜杠必须归一到同一键"
        );
    }
}

/// 覆盖判定按组件、忽略大小写，且拒绝父目录跳转。
#[test]
fn lexical_covers_matches_components_and_rejects_parent_jumps() {
    let root = Path::new("C:/Project");
    assert!(lexical_covers(root, Path::new("C:/Project")));
    assert!(lexical_covers(root, Path::new("C:/Project/src/main.rs")));
    if cfg!(windows) {
        assert!(
            lexical_covers(root, Path::new("c:/project/SRC/Main.rs")),
            "Windows 覆盖判定忽略 ASCII 大小写"
        );
    } else {
        assert!(!lexical_covers(root, Path::new("c:/project/src/main.rs")));
    }
    assert!(
        !lexical_covers(root, Path::new("C:/Projection/src")),
        "字符串前缀不得冒充组件覆盖"
    );
    assert!(
        !lexical_covers(root, Path::new("C:/Project/../Outside")),
        "父目录跳转不得通过词法覆盖"
    );
    assert!(
        !lexical_covers(root, Path::new("C:/Project2/../Project")),
        "含父目录的路径整体拒绝"
    );
    assert!(
        !lexical_covers(Path::new(""), Path::new("C:/Project")),
        "空根不得覆盖任何路径"
    );
}

/// 非 Unicode 路径组件不得经替换字符合并为同一词法键或误判覆盖。
#[test]
fn lexical_keys_and_covers_preserve_non_unicode_components() {
    #[cfg(windows)]
    {
        use std::ffi::OsString;
        use std::os::windows::ffi::OsStringExt;
        use std::path::PathBuf;

        let lone_high = PathBuf::from(OsString::from_wide(&[
            b'C' as u16,
            b':' as u16,
            b'/' as u16,
            b'f' as u16,
            0xD800,
        ]));
        let lone_high_next = PathBuf::from(OsString::from_wide(&[
            b'C' as u16,
            b':' as u16,
            b'/' as u16,
            b'f' as u16,
            0xD801,
        ]));
        let replacement = Path::new("C:/f\u{FFFD}");
        assert_ne!(
            lexical_key(&lone_high),
            lexical_key(replacement),
            "孤立代理项不得与替换字符碰撞"
        );
        assert_ne!(
            lexical_key(&lone_high),
            lexical_key(&lone_high_next),
            "不同孤立代理项必须保留不同身份"
        );
        assert!(
            !lexical_covers(&lone_high, Path::new("C:/f\u{FFFD}/x")),
            "非 Unicode 根不得覆盖替换字符路径"
        );
        assert!(
            !lexical_covers(&lone_high, &lone_high_next.join("x")),
            "不同孤立代理项组件不相等"
        );
    }
    #[cfg(unix)]
    {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let invalid_a = Path::new(OsStr::from_bytes(b"/foo/\xFF"));
        let invalid_b = Path::new(OsStr::from_bytes(b"/foo/\xFE"));
        assert_ne!(lexical_key(invalid_a), lexical_key(invalid_b));
        assert!(!lexical_covers(invalid_a, invalid_b));
    }
}
