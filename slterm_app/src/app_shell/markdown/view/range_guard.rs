//! 渲染前的可见范围守卫：范围必须落在字符边界内并与行内文本一致。

use gpui::{
    AnyElement, App, InteractiveElement as _, IntoElement, ParentElement as _, Styled as _, div,
};
use gpui_component::ActiveTheme as _;
use slterm_document::{
    MarkdownBlock, MarkdownDocument, MarkdownInline, MarkdownInlineKind, MarkdownNestedBlock,
    MarkdownStructure, MarkdownTable,
};

/// 可见文本范围必须落在字符边界内；渲染前的最后一道安全闸。
pub(super) fn valid_visible_range(text: &str, range: &std::ops::Range<usize>) -> bool {
    range.start <= range.end
        && range.end <= text.len()
        && text.is_char_boundary(range.start)
        && text.is_char_boundary(range.end)
}

fn inline_visible_range_valid(block_visible: &str, inline: &MarkdownInline) -> bool {
    let range = inline.visible_range();
    if !valid_visible_range(block_visible, &range) {
        return false;
    }
    if inline.kind() == MarkdownInlineKind::Image {
        return range.is_empty();
    }
    &block_visible[range] == inline.text()
}

fn inlines_ranges_valid(block_visible: &str, inlines: &[MarkdownInline]) -> bool {
    inlines
        .iter()
        .all(|inline| inline_visible_range_valid(block_visible, inline))
}

fn table_ranges_valid(block_visible: &str, table: &MarkdownTable) -> bool {
    table.rows().iter().all(|row| {
        row.cells()
            .iter()
            .all(|cell| inlines_ranges_valid(block_visible, cell.inlines()))
    })
}

fn nested_block_ranges_valid(block_visible: &str, block: &MarkdownNestedBlock) -> bool {
    match block {
        MarkdownNestedBlock::Paragraph { inlines }
        | MarkdownNestedBlock::Heading { inlines, .. } => {
            inlines_ranges_valid(block_visible, inlines)
        }
        MarkdownNestedBlock::Table(table) => table_ranges_valid(block_visible, table),
        MarkdownNestedBlock::Code(_)
        | MarkdownNestedBlock::Html(_)
        | MarkdownNestedBlock::Math { .. }
        | MarkdownNestedBlock::List(_)
        | MarkdownNestedBlock::Quote(_)
        | MarkdownNestedBlock::ThematicBreak => true,
    }
}

/// 块投影是否可用于渲染；任一范围失配都必须回退源码而不是继续映射。
pub(super) fn block_projection_valid(document: &MarkdownDocument, block: &MarkdownBlock) -> bool {
    let Some(block_visible) = document.visible_text().get(block.visible_range()) else {
        return false;
    };
    if !inlines_ranges_valid(block_visible, block.inlines()) {
        return false;
    }
    match block.structure() {
        Some(MarkdownStructure::Table(table)) => table_ranges_valid(block_visible, table),
        Some(structure) => structure
            .nested_blocks()
            .all(|nested| nested_block_ranges_valid(block_visible, nested)),
        None => true,
    }
}

/// 范围失配时按块回退显示可见源码，进程与其余块继续渲染。
pub(super) fn block_source_fallback(
    block: &MarkdownBlock,
    document: &MarkdownDocument,
    index: usize,
    cx: &App,
) -> AnyElement {
    let source = document
        .visible_text()
        .get(block.visible_range())
        .unwrap_or_default()
        .to_owned();
    div()
        .id(("markdown-block-source-fallback", index))
        .debug_selector(move || format!("markdown-block-source-fallback-{index}"))
        .font_family(cx.theme().mono_font_family.clone())
        .whitespace_nowrap()
        .child(source)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visible_range_guard_rejects_mid_char_and_out_of_bounds() {
        let text = "中文abc";
        assert!(valid_visible_range(text, &(0..3)));
        assert!(!valid_visible_range(text, &(1..3)));
        assert!(!valid_visible_range(text, &(0..text.len() + 1)));
        let reversed = std::ops::Range { start: 4, end: 3 };
        assert!(!valid_visible_range(text, &reversed));
    }

    #[test]
    fn parsed_nested_document_passes_projection_guard() {
        let source = "\
- 外层第一段

  1. 内层一
  2. 内层二

  外层第二段

> 引用第一段
>
> 引用第二段

| 左 | 右 |
| --- | --- |
| 左下 | 右下 |
";
        let document = MarkdownDocument::parse(source);
        for block in document.blocks() {
            assert!(
                block_projection_valid(&document, block),
                "投影范围必须通过渲染前校验: {:?}",
                block.kind()
            );
        }
    }
}
