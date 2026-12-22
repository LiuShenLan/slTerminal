//! 锁定 grammar 的 Windows 构建、ABI、真实高亮查询与最小样例审计。

use tree_sitter::{Language, Parser, Query};

fn audit_grammar(name: &str, language: Language, highlights: &str, sample: &str) {
    assert!(
        (13..=15).contains(&language.abi_version()),
        "{name} ABI {} 不在 13..=15",
        language.abi_version()
    );
    let mut parser = Parser::new();
    parser
        .set_language(&language)
        .unwrap_or_else(|error| panic!("{name} grammar 加载失败：{error}"));
    let query = Query::new(&language, highlights)
        .unwrap_or_else(|error| panic!("{name} highlights query 编译失败：{error}"));
    assert!(
        !query.capture_names().is_empty(),
        "{name} highlights query 不含捕获"
    );
    let tree = parser
        .parse(sample, None)
        .unwrap_or_else(|| panic!("{name} 最小样例解析未返回语法树"));
    assert!(
        !tree.root_node().has_error(),
        "{name} 最小样例存在语法错误：{}",
        tree.root_node().to_sexp()
    );
}

#[test]
fn all_grammars_load_with_real_highlights() {
    let javascript = [
        tree_sitter_javascript::HIGHLIGHT_QUERY,
        tree_sitter_javascript::JSX_HIGHLIGHT_QUERY,
    ]
    .join("\n");
    #[rustfmt::skip]
    let cases: [(&str, Language, &str, &str); 28] = [
        ("JavaScript", tree_sitter_javascript::LANGUAGE.into(), &javascript, "const element = <span>ok</span>;\n"),
        ("TypeScript", tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(), tree_sitter_typescript::HIGHLIGHTS_QUERY, "const value: number = 1;\n"),
        ("TSX", tree_sitter_typescript::LANGUAGE_TSX.into(), tree_sitter_typescript::HIGHLIGHTS_QUERY, "const element: JSX.Element = <span>ok</span>;\n"),
        ("Python", tree_sitter_python::LANGUAGE.into(), tree_sitter_python::HIGHLIGHTS_QUERY, "def answer():\n    return 42\n"),
        ("Rust", tree_sitter_rust::LANGUAGE.into(), tree_sitter_rust::HIGHLIGHTS_QUERY, "fn main() { println!(\"ok\"); }\n"),
        ("JSON", tree_sitter_json::LANGUAGE.into(), tree_sitter_json::HIGHLIGHTS_QUERY, "{\"ok\":true}\n"),
        ("JSONC", tree_sitter_json5::LANGUAGE.into(), tree_sitter_json5::HIGHLIGHTS_QUERY, "{unquoted: 1, /* comment */ trailing: true,}\n"),
        ("HTML", tree_sitter_html::LANGUAGE.into(), tree_sitter_html::HIGHLIGHTS_QUERY, "<!DOCTYPE html><html><body>ok</body></html>\n"),
        ("CSS", tree_sitter_css::LANGUAGE.into(), tree_sitter_css::HIGHLIGHTS_QUERY, "a { color: red; }\n"),
        ("SCSS", tree_sitter_scss::language(), tree_sitter_scss::HIGHLIGHTS_QUERY, "$color: red;\na { color: $color; }\n"),
        ("Less", tree_sitter_less::language(), tree_sitter_less::HIGHLIGHTS_QUERY, "@color: red;\na { color: @color; }\n"),
        ("Markdown block", tree_sitter_md::LANGUAGE.into(), tree_sitter_md::HIGHLIGHT_QUERY_BLOCK, "# heading\n"),
        ("Markdown inline", tree_sitter_md::INLINE_LANGUAGE.into(), tree_sitter_md::HIGHLIGHT_QUERY_INLINE, "**bold**\n"),
        ("XML", tree_sitter_xml::LANGUAGE_XML.into(), tree_sitter_xml::XML_HIGHLIGHT_QUERY, "<root>ok</root>\n"),
        ("Shell", tree_sitter_bash::LANGUAGE.into(), tree_sitter_bash::HIGHLIGHT_QUERY, "echo \"ok\"\n"),
        ("PowerShell", tree_sitter_powershell::LANGUAGE.into(), tree_sitter_powershell::HIGHLIGHTS_QUERY, "Write-Output \"ok\"\n"),
        ("Go", tree_sitter_go::LANGUAGE.into(), tree_sitter_go::HIGHLIGHTS_QUERY, "package main\nfunc main() {}\n"),
        ("Java", tree_sitter_java::LANGUAGE.into(), tree_sitter_java::HIGHLIGHTS_QUERY, "class Main {}\n"),
        ("C", tree_sitter_c::LANGUAGE.into(), tree_sitter_c::HIGHLIGHT_QUERY, "int main(void) { return 0; }\n"),
        ("C++", tree_sitter_cpp::LANGUAGE.into(), tree_sitter_cpp::HIGHLIGHT_QUERY, "int main() { return 0; }\n"),
        ("C#", tree_sitter_c_sharp::LANGUAGE.into(), tree_sitter_c_sharp::HIGHLIGHTS_QUERY, "class Program {}\n"),
        ("SQL", tree_sitter_sequel::LANGUAGE.into(), tree_sitter_sequel::HIGHLIGHTS_QUERY, "SELECT 1;\n"),
        ("YAML", tree_sitter_yaml::LANGUAGE.into(), tree_sitter_yaml::HIGHLIGHTS_QUERY, "key: value\n"),
        ("TOML", tree_sitter_toml_ng::LANGUAGE.into(), tree_sitter_toml_ng::HIGHLIGHTS_QUERY, "key = \"value\"\n"),
        ("INI", tree_sitter_ini::LANGUAGE.into(), tree_sitter_ini::HIGHLIGHTS_QUERY, "[section]\nkey = value\n"),
        ("Diff", tree_sitter_diff::LANGUAGE.into(), tree_sitter_diff::HIGHLIGHTS_QUERY, "--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-old\n+new\n"),
        ("Dockerfile", tree_sitter_dockerfile::LANGUAGE.into(), tree_sitter_dockerfile::HIGHLIGHTS_QUERY, "FROM alpine:3.22\n"),
        ("Make", tree_sitter_make::LANGUAGE.into(), tree_sitter_make::HIGHLIGHTS_QUERY, "all:\n\t@echo ok\n"),
    ];
    for (name, language, highlights, sample) in cases {
        audit_grammar(name, language, highlights, sample);
    }
}
