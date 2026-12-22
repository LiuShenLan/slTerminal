//! 构建期由 `assets/file-icons-index.json` 生成到 OUT_DIR 的图标映射与资产表。

include!(concat!(env!("OUT_DIR"), "/file_icons_data.rs"));
