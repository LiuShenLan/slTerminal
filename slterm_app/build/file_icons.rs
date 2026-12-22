//! 构建期把 vscode-icons 索引数据渲染为内嵌映射与资产表。

use std::fmt::Write as _;
use std::path::Path;

use serde::Deserialize;

#[derive(Deserialize)]
struct Index {
    upstream: Upstream,
    defaults: Defaults,
    files: Vec<(String, String)>,
    extensions: Vec<(String, String)>,
    folders: Vec<(String, String, String)>,
    assets: Vec<(String, String)>,
}

#[derive(Deserialize)]
struct Upstream {
    version: String,
    commit: String,
}

#[derive(Deserialize)]
struct Defaults {
    file: String,
    folder: String,
    folder_opened: String,
}

fn rust_string(value: &str) -> String {
    format!("{value:?}")
}

pub(crate) fn generate(index_path: &Path, output: &Path) {
    let raw = std::fs::read_to_string(index_path)
        .unwrap_or_else(|error| panic!("file icon index read failed: {error}"));
    let index: Index = serde_json::from_str(&raw)
        .unwrap_or_else(|error| panic!("file icon index parse failed: {error}"));
    let mut text = String::new();
    writeln!(
        text,
        "// 自动生成：vscode-icons 文件/文件夹图标映射与资产表；请勿手改。"
    )
    .unwrap();
    writeln!(
        text,
        "// 上游：vscode-icons {}（commit {}，MIT）；见 assets/file-icons-index.json 与 scripts/generate_file_icons.py。",
        index.upstream.version, index.upstream.commit
    )
    .unwrap();
    for (name, rows) in [
        ("FILE_NAMES", rows_two(&index.files)),
        ("FILE_EXTENSIONS", rows_two(&index.extensions)),
        ("FOLDER_NAMES", rows_three(&index.folders)),
    ] {
        writeln!(
            text,
            "\n#[rustfmt::skip]\npub(super) const {name}: &[(&str, &str{})] = &[",
            if name == "FOLDER_NAMES" { ", &str" } else { "" }
        )
        .unwrap();
        text.push_str(&rows);
        text.push_str("];\n");
    }
    writeln!(
        text,
        "\npub(super) const DEFAULT_FILE_ICON: &str = {};",
        rust_string(&index.defaults.file)
    )
    .unwrap();
    writeln!(
        text,
        "pub(super) const DEFAULT_FOLDER_ICON: &str = {};",
        rust_string(&index.defaults.folder)
    )
    .unwrap();
    writeln!(
        text,
        "pub(super) const DEFAULT_FOLDER_OPENED_ICON: &str = {};",
        rust_string(&index.defaults.folder_opened)
    )
    .unwrap();
    writeln!(
        text,
        "\n#[rustfmt::skip]\npub(super) const FILE_ICON_ASSETS: &[(&str, &[u8])] = &["
    )
    .unwrap();
    for (chunk_index, chunk) in index.assets.chunks(4).enumerate() {
        if chunk_index > 0 {
            text.push('\n');
        }
        for (entry_index, (path, file)) in chunk.iter().enumerate() {
            if entry_index > 0 {
                text.push_str("     ");
            }
            write!(
                text,
                "({}, include_bytes!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/../assets/file-icons/{}\"))),",
                rust_string(path),
                file.replace('\\', "\\\\").replace('"', "\\\"")
            )
            .unwrap();
        }
    }
    text.push_str("];\n");
    std::fs::write(output, text)
        .unwrap_or_else(|error| panic!("file icon data write failed: {error}"));
}

fn rows_two(rows: &[(String, String)]) -> String {
    rows.iter()
        .map(|(key, value)| format!("    ({}, {}),\n", rust_string(key), rust_string(value)))
        .collect()
}

fn rows_three(rows: &[(String, String, String)]) -> String {
    rows.iter()
        .map(|(key, closed, opened)| {
            format!(
                "    ({}, {}, {}),\n",
                rust_string(key),
                rust_string(closed),
                rust_string(opened)
            )
        })
        .collect()
}
