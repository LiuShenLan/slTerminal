//! 文件/文件夹类型图标映射：按名称匹配 vscode-icons 生成表。

use super::file_icons_data::{
    DEFAULT_FILE_ICON, DEFAULT_FOLDER_ICON, DEFAULT_FOLDER_OPENED_ICON, FILE_EXTENSIONS,
    FILE_NAMES, FOLDER_NAMES,
};

fn lookup_file(paths: &[(&'static str, &'static str)], key: &str) -> Option<&'static str> {
    paths
        .binary_search_by(|(candidate, _)| (*candidate).cmp(key))
        .ok()
        .map(|index| paths[index].1)
}

/// 文件名 → 文件类型图标资产路径。
///
/// 匹配顺序：完整文件名（大小写不敏感）→ 多段后缀（如 `d.ts`）→ 末段扩展名 → 默认文件图标。
pub(crate) fn file_icon_path(name: &str) -> &'static str {
    let lowered = name.to_lowercase();
    if let Some(path) = lookup_file(FILE_NAMES, &lowered) {
        return path;
    }
    let mut search_from = 0;
    while let Some(offset) = lowered[search_from..].find('.') {
        let dot = search_from + offset;
        let suffix = &lowered[dot + 1..];
        if !suffix.is_empty()
            && let Some(path) = lookup_file(FILE_EXTENSIONS, suffix)
        {
            return path;
        }
        search_from = dot + 1;
    }
    DEFAULT_FILE_ICON
}

/// 文件夹名 → 文件夹类型图标资产路径；展开态使用 opened 变体。
pub(crate) fn folder_icon_path(name: &str, expanded: bool) -> &'static str {
    let lowered = name.to_lowercase();
    match FOLDER_NAMES
        .binary_search_by(|(candidate, _, _)| (*candidate).cmp(lowered.as_str()))
        .ok()
        .map(|index| &FOLDER_NAMES[index])
    {
        Some((_, closed, opened)) if expanded => opened,
        Some((_, closed, _)) => closed,
        None if expanded => DEFAULT_FOLDER_OPENED_ICON,
        None => DEFAULT_FOLDER_ICON,
    }
}

#[cfg(test)]
mod file_icons_tests {
    use super::*;

    fn icon_name(path: &str) -> &str {
        path.rsplit('/').next().unwrap()
    }

    #[test]
    fn common_extensions_map_to_vscode_icons() {
        for (name, expected) in [
            ("main.rs", "file_type_rust.svg"),
            ("main.py", "file_type_python.svg"),
            ("main.ts", "file_type_typescript.svg"),
            ("main.tsx", "file_type_reactts_official.svg"),
            ("main.js", "file_type_js.svg"),
            ("notes.md", "file_type_markdown.svg"),
            ("data.json", "file_type_json.svg"),
            ("Cargo.toml", "file_type_cargo.svg"),
            ("config.yml", "file_type_yaml.svg"),
            ("script.ps1", "file_type_powershell.svg"),
            ("run.sh", "file_type_shell.svg"),
            ("main.c", "file_type_c.svg"),
            ("main.cpp", "file_type_cpp.svg"),
            ("main.go", "file_type_go.svg"),
            ("Main.java", "file_type_java.svg"),
        ] {
            assert_eq!(icon_name(file_icon_path(name)), expected, "{name}");
        }
    }

    #[test]
    fn full_filenames_and_globs_match_case_insensitively() {
        for (name, expected) in [
            (".gitignore", "file_type_git.svg"),
            ("package.json", "file_type_npm.svg"),
            ("cargo.toml", "file_type_cargo.svg"),
            ("rust-toolchain.toml", "file_type_rust_toolchain.svg"),
            ("Dockerfile", "file_type_docker.svg"),
            ("BABEL.CONFIG.JS", "file_type_babel.svg"),
            ("docker-compose.yml", "file_type_docker.svg"),
            ("vite.config.ts", "file_type_vite.svg"),
            ("MAIN.RS", "file_type_rust.svg"),
        ] {
            assert_eq!(icon_name(file_icon_path(name)), expected, "{name}");
        }
    }

    #[test]
    fn multi_dot_suffix_takes_precedence_over_last_extension() {
        assert_eq!(
            icon_name(file_icon_path("types.d.ts")),
            "file_type_typescriptdef.svg"
        );
        assert_eq!(
            icon_name(file_icon_path("types.d.mts")),
            "file_type_typescriptdef.svg"
        );
    }

    #[test]
    fn unknown_names_fall_back_to_default_file_icon() {
        assert_eq!(file_icon_path("notes.unknownext"), DEFAULT_FILE_ICON);
        assert_eq!(file_icon_path("no_extension"), DEFAULT_FILE_ICON);
        assert_eq!(DEFAULT_FILE_ICON, "icons/file-icons/default_file.svg");
    }

    #[test]
    fn disabled_rules_are_skipped_and_light_entries_keep_dark_asset() {
        assert_eq!(
            icon_name(file_icon_path("main.ai")),
            "file_type_ai.svg",
            "disabled 的 ai2 不得覆盖已启用的 ai 规则"
        );
        assert_eq!(
            icon_name(file_icon_path("main.ada")),
            "file_type_ada.svg",
            "light 规则使用暗色基础资源"
        );
        assert_eq!(
            icon_name(folder_icon_path("alpine", false)),
            "folder_type_alpine.svg"
        );
        assert_eq!(
            icon_name(folder_icon_path("alpine", true)),
            "folder_type_alpine_opened.svg"
        );
        for path in [
            file_icon_path("main.ai"),
            file_icon_path("main.ada"),
            folder_icon_path("alpine", false),
            folder_icon_path("alpine", true),
        ] {
            assert!(!path.contains("_light"), "{path} 不得引用 light 资源");
            assert!(!path.contains("disabled"), "{path} 不得引用 disabled 资源");
        }
    }

    #[test]
    fn folder_names_map_to_closed_and_opened_variants() {
        for (name, closed, opened) in [
            ("src", "folder_type_src.svg", "folder_type_src_opened.svg"),
            (
                "NODE_MODULES",
                "folder_type_node.svg",
                "folder_type_node_opened.svg",
            ),
            (
                ".github",
                "folder_type_github.svg",
                "folder_type_github_opened.svg",
            ),
            (
                "test",
                "folder_type_test.svg",
                "folder_type_test_opened.svg",
            ),
            (
                "docs",
                "folder_type_docs.svg",
                "folder_type_docs_opened.svg",
            ),
        ] {
            assert_eq!(icon_name(folder_icon_path(name, false)), closed, "{name}");
            assert_eq!(icon_name(folder_icon_path(name, true)), opened, "{name}");
        }
        assert_eq!(
            folder_icon_path("unknown-folder", false),
            DEFAULT_FOLDER_ICON
        );
        assert_eq!(
            folder_icon_path("unknown-folder", true),
            DEFAULT_FOLDER_OPENED_ICON
        );
        assert_eq!(DEFAULT_FOLDER_ICON, "icons/file-icons/default_folder.svg");
        assert_eq!(
            DEFAULT_FOLDER_OPENED_ICON,
            "icons/file-icons/default_folder_opened.svg"
        );
    }
}
