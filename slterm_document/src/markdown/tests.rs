use super::*;

/// 嵌套块文本汇总只服务结构断言。
fn nested_blocks_text(blocks: &[MarkdownNestedBlock]) -> String {
    let mut output = String::new();
    for block in blocks {
        match block {
            MarkdownNestedBlock::Paragraph { inlines }
            | MarkdownNestedBlock::Heading { inlines, .. } => {
                for inline in inlines {
                    output.push_str(inline.text());
                }
            }
            MarkdownNestedBlock::Code(code) => output.push_str(code.source()),
            MarkdownNestedBlock::Html(fragment) => output.push_str(&fragment.visible_text()),
            MarkdownNestedBlock::Table(table) => {
                for row in table.rows() {
                    for cell in row.cells() {
                        for inline in cell.inlines() {
                            output.push_str(inline.text());
                        }
                    }
                }
            }
            MarkdownNestedBlock::Math { source } => output.push_str(source),
            MarkdownNestedBlock::List(list) => {
                for item in list.items() {
                    output.push_str(&nested_blocks_text(item.blocks()));
                }
            }
            MarkdownNestedBlock::Quote(blocks) => {
                output.push_str(&nested_blocks_text(blocks));
            }
            MarkdownNestedBlock::ThematicBreak => {}
        }
    }
    output
}

/// 引用与列表项内的块必须保留真实类型；可见文本仍覆盖全部内容。
#[test]
fn nested_block_content_in_quotes_and_lists_stays_visible() {
    let source = "> para one\n>\n> ```rust\n> fn main() {}\n> ```\n>\n> <div>html block</div>\n\n- item one\n\n  ```js\n  code();\n  ```\n\n  <details>\n  <summary>html item</summary>\n  </details>\n";
    let document = MarkdownDocument::parse(source);
    let block = &document.blocks()[0];
    assert_eq!(block.kind(), &MarkdownBlockKind::Quote);
    let visible = &document.visible_text()[block.visible_range()];
    let Some(MarkdownStructure::Quote(nested)) = block.structure() else {
        panic!("引用必须携带嵌套块结构");
    };
    assert!(
        nested
            .iter()
            .any(|nested| matches!(nested, MarkdownNestedBlock::Paragraph { .. })),
        "引用内段落必须保留为段落块: {nested:?}"
    );
    assert!(
        nested
            .iter()
            .any(|nested| matches!(nested, MarkdownNestedBlock::Code(_))),
        "引用内代码必须保留为代码块: {nested:?}"
    );
    assert!(
        nested
            .iter()
            .any(|nested| matches!(nested, MarkdownNestedBlock::Html(_))),
        "引用内 HTML 必须保留为 HTML 块: {nested:?}"
    );
    let nested_text = nested_blocks_text(nested);
    for expected in ["para one", "fn main() {}", "html block"] {
        assert!(
            visible.contains(expected),
            "引用可见文本缺少 {expected}: {visible}"
        );
        assert!(
            nested_text.contains(expected),
            "引用嵌套块缺少 {expected}: {nested_text}"
        );
    }

    let list = document
        .blocks()
        .iter()
        .find(|block| block.kind() == &MarkdownBlockKind::List)
        .expect("列表块必须存在");
    let visible = &document.visible_text()[list.visible_range()];
    let item = match list.structure() {
        Some(MarkdownStructure::List(list)) => list.items().first(),
        _ => None,
    }
    .expect("列表项必须存在");
    assert!(
        item.blocks()
            .iter()
            .any(|nested| matches!(nested, MarkdownNestedBlock::Code(_))),
        "列表项代码必须保留为代码块: {:?}",
        item.blocks()
    );
    assert!(
        item.blocks()
            .iter()
            .any(|nested| matches!(nested, MarkdownNestedBlock::Html(_))),
        "列表项 HTML 必须保留为 HTML 块: {:?}",
        item.blocks()
    );
    let item_text = nested_blocks_text(item.blocks());
    for expected in ["item one", "code();", "html item"] {
        assert!(
            visible.contains(expected),
            "列表可见文本缺少 {expected}: {visible}"
        );
        assert!(
            item_text.contains(expected),
            "列表项嵌套块缺少 {expected}: {item_text}"
        );
    }
}

#[test]
fn front_matter_is_validated_and_invalid_yaml_restarts_as_markdown() {
    let valid = MarkdownDocument::parse("---\ntitle: Test\n---\n# Body\n");
    assert!(matches!(
        valid.blocks()[0].kind(),
        MarkdownBlockKind::FrontMatter
    ));
    assert!(valid.find_literal("title").is_empty());
    assert_eq!(valid.headings()[0].anchor(), "body");

    for source in [
        "---\ntitle: [broken\n---\n# Body\n".to_owned(),
        format!("---\n{}\n---\n# Body\n", "x".repeat(65_537)),
        format!(
            "---\n{}---\n# Body\n",
            (0..4100)
                .map(|index| format!("key{index}: value\n"))
                .collect::<String>()
        ),
        format!(
            "---\n{}---\n# Body\n",
            (0..80)
                .map(|depth| format!("{}key:\n", "  ".repeat(depth)))
                .collect::<String>()
        ),
    ] {
        let invalid = MarkdownDocument::parse(&source);
        assert!(
            invalid
                .blocks()
                .iter()
                .all(|block| !matches!(block.kind(), MarkdownBlockKind::FrontMatter)),
            "非法或超限 YAML 不得保留 front matter 语义"
        );
        assert_eq!(invalid.headings().last().unwrap().anchor(), "body");
    }
    assert!(
        MarkdownDocument::parse("---\ntitle: [broken\n---\n# Body\n")
            .visible_text()
            .contains("title: [broken")
    );
}

#[test]
fn source_ranges_preserve_unicode_and_multiline_block_boundaries() {
    let source = "# 你好\n\n```rust\nfn main() {}\n```\n";
    let document = MarkdownDocument::parse(source);
    let ranges = document
        .blocks()
        .iter()
        .map(|block| block.source_range())
        .collect::<Vec<_>>();
    assert_eq!(ranges, [0..8, 10..34]);
    assert_eq!(&source[ranges[0].clone()], "# 你好");
    assert_eq!(&source[ranges[1].clone()], "```rust\nfn main() {}\n```");
    assert_eq!(document.find_literal("你好")[0].block(), BlockId(0));
}

#[test]
fn nested_html_fragment_links_are_collected_for_the_top_level_block() {
    let document = MarkdownDocument::parse("> <div><a href=\"https://example.com\">x</a></div>\n");
    assert!(
        document
            .links()
            .iter()
            .any(|link| link.url() == "https://example.com"),
        "嵌套 HTML 块内的安全链接必须进入 links()"
    );
}
