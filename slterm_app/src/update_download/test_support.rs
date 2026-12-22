//! 更新下载模块共享测试夹具：官方资产合同与摘要计算。

use sha2::{Digest as _, Sha256};

use super::UpdateAsset;
use crate::update_check::RELEASE_DOWNLOAD_PREFIX;

pub(super) fn sha256_hex(body: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(body);
    super::hex_encode(&hasher.finalize())
}

pub(super) fn installer_asset_with(
    version: &str,
    size: Option<u64>,
    digest: Option<String>,
) -> UpdateAsset {
    let name = format!("slTerminal-v{version}-windows-x64-setup.exe");
    UpdateAsset {
        version: version.to_owned(),
        url: format!("{RELEASE_DOWNLOAD_PREFIX}v{version}/{name}"),
        name,
        size,
        digest,
    }
}

pub(super) fn installer_asset(version: &str, body: &[u8]) -> UpdateAsset {
    installer_asset_with(version, Some(body.len() as u64), Some(sha256_hex(body)))
}
