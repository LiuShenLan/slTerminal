//! 工作区状态存储共用错误与访问模式。

use std::fmt;
use std::io;

/// 当前打开允许的持久化操作。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DatabaseAccess {
    ReadWrite,
    ReadOnlyHigherVersion,
}

/// 持久化适配错误；展示层不接收路径或底层存储消息。
#[derive(Debug)]
pub(crate) enum DatabaseError {
    WrongApplication,
    IncompatibleSchema,
    Corrupt,
    InvalidData,
    StorageContract,
    BackupTargetExists,
    Io(io::Error),
}

impl fmt::Display for DatabaseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::WrongApplication => "状态文件不属于本应用",
            Self::IncompatibleSchema => "状态文件版本不受支持",
            Self::Corrupt => "状态文件已损坏",
            Self::InvalidData => "持久化数据不受支持",
            Self::StorageContract => "持久化存储合同不满足",
            Self::BackupTargetExists => "备份临时目标已存在",
            Self::Io(_) => "持久化 I/O 失败",
        })
    }
}

impl std::error::Error for DatabaseError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for DatabaseError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}
