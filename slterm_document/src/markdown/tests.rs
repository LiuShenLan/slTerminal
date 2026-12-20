use super::*;
use crate::LanguageId;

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
fn gfm_alerts_footnotes_math_and_fallbacks_share_the_projection() {
    let document = MarkdownDocument::parse(
        "| A |\n| - |\n| ~~x~~ |\n\n- [x] done\n\n> [!NOTE]\n> safe\n\n> [!UNKNOWN]\n> ordinary\n\nFootnote[^ok] and missing[^none].\n\n[^ok]: note text\n\n$$\nx^2\n$$\n\nPrice $5 and $6.\n",
    );
    for expected in [
        MarkdownBlockKind::Table,
        MarkdownBlockKind::List,
        MarkdownBlockKind::Alert(MarkdownAlertKind::Note),
        MarkdownBlockKind::Quote,
        MarkdownBlockKind::Footnote,
        MarkdownBlockKind::Math,
    ] {
        assert!(
            document
                .blocks()
                .iter()
                .any(|block| block.kind() == &expected)
        );
    }
    assert!(document.visible_text().contains("note text"));
    assert!(document.visible_text().contains("missing[^none]"));
    assert!(
        document.visible_text().contains("Footnote[^ok]"),
        "已定义脚注引用必须以可见标记进入正文: {}",
        document.visible_text()
    );
    let (footnote_block, footnote_inline) = document
        .blocks()
        .iter()
        .find_map(|block| {
            block
                .inlines()
                .iter()
                .find(|inline| inline.kind() == MarkdownInlineKind::FootnoteReference)
                .map(|inline| (block, inline))
        })
        .expect("脚注引用 inline 必须存在");
    let range = footnote_inline.visible_range();
    let start = footnote_block.visible_range().start;
    assert_eq!(
        &document.visible_text()[start + range.start..start + range.end],
        "[^ok]",
        "查找与选区必须覆盖脚注标记"
    );
    assert_eq!(footnote_inline.url(), Some("#fn-ok"));
    assert!(document.visible_text().contains("Price $5 and $6."));
    let note = document
        .anchors()
        .iter()
        .find(|anchor| anchor.kind() == MarkdownAnchorKind::Footnote)
        .unwrap();
    assert!(
        document
            .links()
            .iter()
            .any(|link| link.target() == Some(note.block()))
    );
}

#[test]
fn anchors_normalize_unicode_and_allocate_stable_duplicate_suffixes() {
    let document = MarkdownDocument::parse("# Ｈｅｌｌｏ　世界！\n\n# !!!\n\n# !!!\n");
    let anchors = document
        .headings()
        .iter()
        .map(|heading| heading.anchor())
        .collect::<Vec<_>>();
    assert_eq!(anchors, ["hello-世界", "section", "section-1"]);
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
fn unsafe_html_is_projected_to_bounded_whitelisted_nodes() {
    let document = MarkdownDocument::parse(
        "<section><script>alert(1)</script><a href=\"https://safe.example\" onclick=\"alert(2)\">Safe</a><a href=\"javascript:alert(3)\">Rejected link</a><img src=\"https://images.example/x.png\" alt=\"Hidden alt\"><kbd>Ctrl</kbd></section>\n",
    );
    let fragment = document
        .blocks()
        .iter()
        .find_map(|block| match block.kind() {
            MarkdownBlockKind::Html(fragment) => Some(fragment),
            _ => None,
        });
    assert!(fragment.is_some());
    assert!(document.visible_text().contains("Safe"));
    assert!(document.visible_text().contains("Rejected link"));
    assert!(document.visible_text().contains("Ctrl"));
    for hidden in [
        "alert(1)",
        "alert(2)",
        "alert(3)",
        "Hidden alt",
        "safe.example",
        "<section>",
        "onclick",
    ] {
        assert!(
            !document.visible_text().contains(hidden),
            "危险或原始 HTML 不得进入查找: {hidden}"
        );
    }
    assert_eq!(
        document
            .links()
            .iter()
            .map(|link| link.url())
            .collect::<Vec<_>>(),
        ["https://safe.example"]
    );

    let inline = MarkdownDocument::parse(
        "Before <script>inline_alert()<a href=\"https://hidden.example\">Hidden link</a></script><kbd>Ctrl</kbd> after\n",
    );
    assert!(
        crate::markdown_html::inline_tag("<script>")
            .unwrap()
            .dangerous
    );
    assert!(
        crate::markdown_html::inline_tag("</script>")
            .unwrap()
            .closing
    );
    assert!(inline.visible_text().contains("Before"));
    assert!(inline.visible_text().contains("Ctrl"));
    assert!(inline.visible_text().contains("after"));
    assert!(!inline.visible_text().contains("inline_alert"));
    assert!(!inline.visible_text().contains("Hidden link"));
    assert!(inline.links().is_empty());
}

#[test]
fn oversized_html_fragment_degrades_without_touching_other_blocks() {
    let attributes = (0..17)
        .map(|index| format!("data-budget-{index}=\"x\""))
        .collect::<Vec<_>>()
        .join(" ");
    for (budget, source) in [
        ("bytes", format!("<div>\n{}\n</div>", "x".repeat(64 * 1024))),
        ("nodes", "<div>".repeat(4097)),
        (
            "text_nodes",
            "<div>".to_owned() + &"x<!---->".repeat(4097) + "</div>",
        ),
        ("depth", "<div>".repeat(80)),
        ("attributes", format!("<div {attributes}>safe</div>")),
    ] {
        let source = format!("{source}\n\n# Safe\n");
        let document = MarkdownDocument::parse(&source);
        assert!(document.headings()[0].anchor() == "safe");
        assert!(!document.visible_text().contains("<div>"));
        assert!(
            document.blocks().iter().any(|block| match block.kind() {
                MarkdownBlockKind::Html(fragment) => fragment.is_degraded(),
                _ => false,
            }),
            "{budget} 超限片段必须携带明确降级事实"
        );
    }
}

#[test]
fn inline_projection_shares_styles_images_math_and_visible_ranges() {
    let source = "Plain **strong *both*** ~~gone~~ `code` $x^2$ ![alt](image.png) [link](https://example.com) <sub>lower</sub><sup>upper</sup><kbd>Ctrl</kbd>\n";
    let document = MarkdownDocument::parse(source);
    let inline = document.blocks()[0].inlines();
    assert!(inline.iter().any(|run| {
        run.text().trim() == "strong" && run.style().strong && !run.style().emphasis
    }));
    assert!(
        inline
            .iter()
            .any(|run| { run.text() == "both" && run.style().strong && run.style().emphasis })
    );
    assert!(
        inline
            .iter()
            .any(|run| { run.text() == "gone" && run.style().strikethrough })
    );
    assert!(
        inline
            .iter()
            .any(|run| run.kind() == MarkdownInlineKind::Code)
    );
    let math = inline
        .iter()
        .find(|run| run.kind() == MarkdownInlineKind::Math)
        .unwrap();
    assert_eq!(math.text(), "x^2");
    assert_eq!(&document.visible_text()[math.visible_range()], "x^2");
    let image = inline
        .iter()
        .find(|run| run.kind() == MarkdownInlineKind::Image)
        .unwrap();
    assert_eq!(image.text(), "alt");
    assert_eq!(image.url(), Some("image.png"));
    assert!(image.visible_range().is_empty());
    assert!(document.find_literal("alt").is_empty());
    assert!(
        inline
            .iter()
            .any(|run| { run.text() == "link" && run.url() == Some("https://example.com") })
    );
    for (text, expected) in [("lower", "sub"), ("upper", "sup"), ("Ctrl", "kbd")] {
        let run = inline.iter().find(|run| run.text() == text).unwrap();
        let style = run.style();
        assert_eq!(
            (style.subscript, style.superscript, style.kbd),
            (expected == "sub", expected == "sup", expected == "kbd")
        );
    }
}

#[test]
fn list_and_table_structures_share_the_same_ast_projection() {
    let document = MarkdownDocument::parse(
        "3. first\n4. second\n\n- [ ] parent\n  - [x] child\n\n| Left | Right |\n|:---|---:|\n| a | **b** |\n",
    );
    let lists = document
        .blocks()
        .iter()
        .filter_map(|block| match block.structure() {
            Some(MarkdownStructure::List(list)) => Some(list),
            _ => None,
        })
        .collect::<Vec<_>>();
    let ordered = lists[0].items();
    assert_eq!(ordered[0].ordinal(), Some(3));
    assert_eq!(ordered[1].ordinal(), Some(4));
    let parent = &lists[1].items()[0];
    assert_eq!(parent.checked(), Some(false));
    assert!(nested_blocks_text(parent.blocks()).contains("parent"));
    let child = &parent.children()[0];
    assert_eq!(child.checked(), Some(true));
    assert_eq!(child.depth(), 1);
    assert!(nested_blocks_text(child.blocks()).contains("child"));

    let table = document
        .blocks()
        .iter()
        .find_map(|block| match block.structure() {
            Some(MarkdownStructure::Table(table)) => Some(table),
            _ => None,
        });
    let table = table.unwrap();
    assert_eq!(
        table.alignments(),
        [MarkdownAlignment::Left, MarkdownAlignment::Right]
    );
    assert!(table.rows()[0].header());
    assert!(
        table.rows()[1].cells()[1]
            .inlines()
            .iter()
            .any(|run| run.text() == "b" && run.style().strong)
    );
}

#[test]
fn one_projection_drives_outline_visible_search_links_and_mermaid_code() {
    let document = MarkdownDocument::parse(
        "# Hello\n\n# Hello\n\nVisible [guide](https://example.com) and [next](#hello-1).\n\n```mermaid\ngraph TD; A-->B\n```\n",
    );

    let headings = document.headings();
    assert_eq!(headings.len(), 2);
    assert_eq!(headings[0].anchor(), "hello");
    assert_eq!(headings[1].anchor(), "hello-1");
    assert_eq!(document.outline(), headings);
    assert_eq!(
        document.resolve_anchor("hello-1"),
        Some(headings[1].block())
    );

    let links = document.links();
    assert_eq!(links.len(), 2);
    assert_eq!(links[0].url(), "https://example.com");
    assert_eq!(links[1].fragment(), Some("hello-1"));
    assert_eq!(links[1].target(), Some(headings[1].block()));

    assert_eq!(document.find_literal("Visible").len(), 1);
    assert!(document.find_literal("example.com").is_empty());
    assert!(document.find_literal("# Hello").is_empty());
    assert_eq!(document.find_literal("graph TD").len(), 1);

    let code = document
        .blocks()
        .iter()
        .find_map(|block| match block.kind() {
            MarkdownBlockKind::Code(code) => Some(code),
            _ => None,
        });
    assert_eq!(code.unwrap().language(), LanguageId::Mermaid);
    assert_eq!(code.unwrap().source(), "graph TD; A-->B\n");
}

#[test]
fn literal_search_maps_each_match_to_its_own_block() {
    let source = (0..12)
        .map(|index| format!("needle {index}\n\n"))
        .collect::<String>();
    let document = MarkdownDocument::parse(&source);
    let matches = document.find_literal("needle");
    assert_eq!(matches.len(), 12);
    for (index, matched) in matches.iter().enumerate() {
        assert_eq!(matched.block(), BlockId(index));
    }
}

fn assert_inline_visible_range(block_visible: &str, inline: &MarkdownInline) {
    if inline.kind() == MarkdownInlineKind::Image {
        return;
    }
    let range = inline.visible_range();
    assert!(
        range.end <= block_visible.len(),
        "范围越界: {range:?} / {}",
        block_visible.len()
    );
    assert!(
        block_visible.is_char_boundary(range.start) && block_visible.is_char_boundary(range.end),
        "范围不在字符边界: {range:?}"
    );
    assert_eq!(
        &block_visible[range.clone()],
        inline.text(),
        "行内范围必须指向自身文本"
    );
}

fn assert_list_item_ranges(block_visible: &str, items: &[MarkdownListItem]) {
    for item in items {
        assert_nested_visible_ranges(block_visible, item.blocks());
        assert_list_item_ranges(block_visible, item.children());
    }
}

fn assert_nested_visible_ranges(block_visible: &str, blocks: &[MarkdownNestedBlock]) {
    for block in blocks {
        match block {
            MarkdownNestedBlock::Paragraph { inlines }
            | MarkdownNestedBlock::Heading { inlines, .. } => {
                for inline in inlines {
                    assert_inline_visible_range(block_visible, inline);
                }
            }
            MarkdownNestedBlock::Table(table) => {
                for row in table.rows() {
                    for cell in row.cells() {
                        for inline in cell.inlines() {
                            assert_inline_visible_range(block_visible, inline);
                        }
                    }
                }
            }
            MarkdownNestedBlock::List(list) => {
                assert_list_item_ranges(block_visible, list.items());
            }
            MarkdownNestedBlock::Quote(blocks) => {
                assert_nested_visible_ranges(block_visible, blocks);
            }
            MarkdownNestedBlock::Code(_)
            | MarkdownNestedBlock::Html(_)
            | MarkdownNestedBlock::Math { .. }
            | MarkdownNestedBlock::ThematicBreak => {}
        }
    }
}

fn assert_block_structure_ranges(document: &MarkdownDocument, block: &MarkdownBlock) {
    let block_visible = &document.visible_text()[block.visible_range()];
    match block.structure() {
        Some(MarkdownStructure::List(list)) => {
            assert_list_item_ranges(block_visible, list.items());
        }
        Some(MarkdownStructure::Quote(blocks)) => {
            assert_nested_visible_ranges(block_visible, blocks);
        }
        Some(MarkdownStructure::Table(table)) => {
            for row in table.rows() {
                for cell in row.cells() {
                    for inline in cell.inlines() {
                        assert_inline_visible_range(block_visible, inline);
                    }
                }
            }
        }
        None => {}
    }
}

#[test]
fn nested_inline_visible_ranges_track_block_visible_text() {
    let source = "\
- outer first

  1. inner one
  2. inner two

  outer second

> quote first
>
> quote second

| left | right |
| --- | --- |
| lower left | lower right |

- parent

  - child [^note]

[^note]: footnote body
";
    let document = MarkdownDocument::parse(source);
    for block in document.blocks() {
        assert_block_structure_ranges(&document, block);
    }
}

#[test]
fn footnote_anchors_are_unique_and_references_resolve_to_footnote_block() {
    let source = "# fn-note\n\nref[^note]\n\n[^note]: def\n";
    let document = MarkdownDocument::parse(source);
    let ids: Vec<_> = document
        .anchors()
        .iter()
        .map(|anchor| anchor.id())
        .collect();
    let unique: std::collections::BTreeSet<_> = ids.iter().collect();
    assert_eq!(unique.len(), ids.len(), "锚点 id 必须唯一: {ids:?}");
    let footnote_block = document
        .blocks()
        .iter()
        .find(|block| matches!(block.kind(), MarkdownBlockKind::Footnote))
        .map(MarkdownBlock::id)
        .expect("脚注定义块");
    let reference = document
        .links()
        .iter()
        .find(|link| link.url().starts_with("#fn-note"))
        .expect("脚注引用链接");
    assert_eq!(reference.target(), Some(footnote_block));
    assert_eq!(reference.fragment(), Some("fn-note-1"));
}

#[test]
fn find_literal_drops_matches_spanning_block_separators() {
    let document = MarkdownDocument::parse("a\n\nb\n");
    assert!(document.find_literal("a\nb").is_empty());
    let matches = document.find_literal("b");
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].block(), document.blocks()[1].id());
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
