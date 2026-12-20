//! Comrak 投影的只读 GPUI 呈现；不重新解析 Markdown 或 HTML。

use std::cell::RefCell;
use std::collections::HashMap;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, Context, InteractiveElement as _, InteractiveText, IntoElement,
    ParentElement as _, ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _,
    StyledImage as _, StyledText, WeakEntity, Window, div, px, relative,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::Input;
use gpui_component::{ActiveTheme as _, IconName, StyledExt as _, h_flex, v_flex};
use slterm_document::{
    MarkdownAnchorKind, MarkdownBlock, MarkdownBlockKind, MarkdownDocument, MarkdownInline,
    MarkdownInlineKind, MarkdownListItem, MarkdownNestedBlock, MarkdownStructure, MarkdownTable,
};

use super::super::formula::logical_formula_size;
use super::super::progressive::{MarkdownBlockOutcome, MarkdownRenderDecision};
use super::super::{
    CloseMarkdownSearch, FindMarkdown, FindNextMarkdown, FindPreviousMarkdown,
    MarkdownClearLinkFocus, MarkdownNextLink, MarkdownOpenLink, MarkdownPreviousLink,
    MarkdownZoomIn, MarkdownZoomOut, MarkdownZoomReset, RenderLargeMarkdown, ScrollMarkdownBottom,
    ScrollMarkdownDown, ScrollMarkdownPageDown, ScrollMarkdownPageUp, ScrollMarkdownTop,
    ScrollMarkdownUp, ToggleMarkdownMode, ToggleMarkdownOutline,
};
use super::code_highlights::CodeHighlights;
use super::html::render_html_fragment;
use super::range_guard::{block_projection_valid, block_source_fallback};
use super::selection::{LayoutSegment, highlight_selected_runs};
use super::{KeyboardScroll, MarkdownView, MarkdownViewEvent};
use crate::app_shell::config::Settings;
use crate::app_shell::text_view::{MarkdownMode, capture_color};
use crate::i18n::Message;

#[cfg(all(test, feature = "gpui-test-support"))]
mod selection_tests {
    include!("render_selection_tests.rs");
}

#[cfg(all(test, feature = "gpui-test-support"))]
thread_local! {
    static PAINTED_RUNS: RefCell<Vec<(String, gpui::Hsla)>> = const { RefCell::new(Vec::new()) };
}

#[cfg(all(test, feature = "gpui-test-support"))]
pub(super) fn painted_runs_for_test() -> Vec<(String, gpui::Hsla)> {
    PAINTED_RUNS.with(|runs| runs.borrow().clone())
}

pub(super) fn render_markdown(
    view: &mut MarkdownView,
    _window: &mut Window,
    cx: &mut Context<'_, MarkdownView>,
) -> AnyElement {
    let decision = view.effective_mode();
    let content = match decision {
        MarkdownRenderDecision::Source => view.source.clone().into_any_element(),
        MarkdownRenderDecision::Forbidden => div()
            .p_4()
            .text_color(cx.theme().muted_foreground)
            .child(
                cx.global::<Settings>()
                    .language
                    .text(Message::EditorRenderForbidden),
            )
            .into_any_element(),
        MarkdownRenderDecision::Progressive => render_document(view, cx),
    };
    let mut root = div()
        .id("markdown-view")
        .debug_selector(|| "markdown-view".to_string())
        .key_context("MarkdownView")
        .track_focus(&view.focus)
        .size_full()
        .min_w_0()
        .min_h_0()
        .flex()
        .flex_col()
        .bg(cx.theme().background)
        .on_action(cx.listener(|view, _: &ToggleMarkdownMode, window, cx| {
            view.toggle_mode(window, cx);
        }))
        .on_action(cx.listener(|view, _: &ToggleMarkdownOutline, _, cx| {
            view.toggle_outline(cx);
        }))
        .on_action(cx.listener(|view, _: &ScrollMarkdownUp, _, cx| {
            view.scroll_keyboard(KeyboardScroll::LineUp, cx);
        }))
        .on_action(cx.listener(|view, _: &ScrollMarkdownDown, _, cx| {
            view.scroll_keyboard(KeyboardScroll::LineDown, cx);
        }))
        .on_action(cx.listener(|view, _: &ScrollMarkdownPageUp, _, cx| {
            view.scroll_keyboard(KeyboardScroll::PageUp, cx);
        }))
        .on_action(cx.listener(|view, _: &ScrollMarkdownPageDown, _, cx| {
            view.scroll_keyboard(KeyboardScroll::PageDown, cx);
        }))
        .on_action(cx.listener(|view, _: &ScrollMarkdownTop, _, cx| {
            view.scroll_keyboard(KeyboardScroll::Top, cx);
        }))
        .on_action(cx.listener(|view, _: &ScrollMarkdownBottom, _, cx| {
            view.scroll_keyboard(KeyboardScroll::Bottom, cx);
        }))
        .on_action(cx.listener(|view, _: &MarkdownNextLink, _, cx| {
            view.move_link_focus(true, cx);
        }))
        .on_action(cx.listener(|view, _: &MarkdownPreviousLink, _, cx| {
            view.move_link_focus(false, cx);
        }))
        .on_action(cx.listener(|view, _: &MarkdownOpenLink, _, cx| {
            view.open_focused_link(cx);
        }))
        .on_action(cx.listener(|view, _: &MarkdownClearLinkFocus, _, cx| {
            view.clear_link_focus(cx);
        }))
        .on_action(cx.listener(|view, _: &FindMarkdown, window, cx| {
            view.open_search(window, cx);
        }))
        .on_action(cx.listener(|view, _: &FindNextMarkdown, _, cx| {
            view.move_search(true, cx);
        }))
        .on_action(cx.listener(|view, _: &FindPreviousMarkdown, _, cx| {
            view.move_search(false, cx);
        }))
        .on_action(cx.listener(|view, _: &CloseMarkdownSearch, window, cx| {
            view.close_search(window, cx);
        }))
        .on_action(cx.listener(|view, _: &MarkdownZoomIn, _, cx| view.zoom_in(cx)))
        .on_action(cx.listener(|view, _: &MarkdownZoomOut, _, cx| view.zoom_out(cx)))
        .on_action(cx.listener(|view, _: &MarkdownZoomReset, _, cx| view.zoom_reset(cx)))
        .on_scroll_wheel(cx.listener(|view, event, _, cx| view.zoom_wheel(event, cx)))
        .on_action(cx.listener(|view, _: &RenderLargeMarkdown, _, cx| {
            view.allow_large_document(cx);
        }))
        .on_action(
            cx.listener(|_, _: &crate::app_shell::text_view::SaveFile, _, cx| {
                cx.emit(MarkdownViewEvent::Save);
            }),
        )
        .on_action(
            cx.listener(|_, _: &crate::app_shell::text_view::SaveAsFile, _, cx| {
                cx.emit(MarkdownViewEvent::SaveAs);
            }),
        )
        .on_action(cx.listener(|view, _: &gpui_component::input::Copy, _, cx| {
            if view.effective_mode() == MarkdownRenderDecision::Progressive {
                view.copy_rendered_selection(cx);
            } else {
                cx.propagate();
            }
        }))
        .on_action(
            cx.listener(|view, _: &gpui_component::input::SelectAll, _, cx| {
                if view.effective_mode() == MarkdownRenderDecision::Progressive {
                    view.select_all_rendered();
                    cx.notify();
                } else {
                    cx.propagate();
                }
            }),
        )
        .child(render_toolbar(view, decision, cx))
        .child(
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .child(
                    div()
                        .id("markdown-content")
                        .debug_selector(|| "markdown-content".to_owned())
                        .size_full()
                        .min_w_0()
                        .child(content),
                )
                .when(
                    decision == MarkdownRenderDecision::Progressive && view.outline,
                    |host| host.child(render_outline(view, cx)),
                ),
        );
    if decision == MarkdownRenderDecision::Forbidden {
        root = root.text_color(cx.theme().muted_foreground);
    }
    root.into_any_element()
}

fn render_search(view: &MarkdownView, cx: &mut Context<'_, MarkdownView>) -> Option<AnyElement> {
    let search = view.search.as_ref()?;
    let position = search.active.map_or(0, |active| active + 1);
    let input = search.input.clone();
    Some(
        h_flex()
            .key_context("MarkdownSearch")
            .gap_1()
            .child(
                div()
                    .id("markdown-search-input")
                    .debug_selector(|| "markdown-search-input".to_string())
                    .w(crate::app_shell::ui_scale::px(220.0))
                    .child(Input::new(&input)),
            )
            .child(
                div()
                    .min_w(crate::app_shell::ui_scale::px(40.0))
                    .text_center()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(format!("{position}/{}", search.matches.len())),
            )
            .child(
                Button::new("markdown-search-previous")
                    .label("↑")
                    .ghost()
                    .on_click(cx.listener(|view, _, _, cx| view.move_search(false, cx))),
            )
            .child(
                Button::new("markdown-search-next")
                    .label("↓")
                    .ghost()
                    .on_click(cx.listener(|view, _, _, cx| view.move_search(true, cx))),
            )
            .child(
                Button::new("markdown-search-close")
                    .label("×")
                    .ghost()
                    .on_click(cx.listener(|view, _, window, cx| view.close_search(window, cx))),
            )
            .into_any_element(),
    )
}

fn render_toolbar(
    view: &MarkdownView,
    decision: MarkdownRenderDecision,
    cx: &mut Context<'_, MarkdownView>,
) -> AnyElement {
    let language = cx.global::<Settings>().language;
    let mode_label = if view.mode == MarkdownMode::Render {
        language.text(Message::EditorSource)
    } else {
        language.text(Message::EditorPreview)
    };
    h_flex()
        .id("markdown-toolbar")
        .h(crate::app_shell::ui_scale::px(36.0))
        .flex_shrink_0()
        .px_2()
        .gap_1()
        .border_b_1()
        .border_color(cx.theme().border)
        .child(
            Button::new("markdown-toggle-mode")
                .label(mode_label)
                .ghost()
                .on_click(cx.listener(|view, _, window, cx| view.toggle_mode(window, cx))),
        )
        .child(
            Button::new("markdown-toggle-outline")
                .icon(IconName::PanelRight)
                .tooltip_with_action(
                    language.text(Message::EditorOutline),
                    &ToggleMarkdownOutline,
                    Some("MarkdownView"),
                )
                .ghost()
                .on_click(cx.listener(|view, _, _, cx| view.toggle_outline(cx))),
        )
        .when_some(render_search(view, cx), |bar, search| bar.child(search))
        .child(div().flex_1())
        .child(
            Button::new("markdown-zoom-out")
                .label("−")
                .ghost()
                .on_click(cx.listener(|view, _, _, cx| view.zoom_out(cx))),
        )
        .child(
            div()
                .id("markdown-zoom-reset")
                .debug_selector(|| "markdown-zoom-reset".to_owned())
                .min_w(crate::app_shell::ui_scale::px(48.0))
                .text_center()
                .text_xs()
                .cursor_pointer()
                .text_color(cx.theme().muted_foreground)
                .on_click(cx.listener(|view, _, _, cx| view.zoom_reset(cx)))
                .child(format!("{}%", (view.zoom + 5) / 10)),
        )
        .child(
            Button::new("markdown-zoom-in")
                .label("+")
                .ghost()
                .on_click(cx.listener(|view, _, _, cx| view.zoom_in(cx))),
        )
        .when(
            view.mode == MarkdownMode::Render && decision == MarkdownRenderDecision::Source,
            |bar| {
                bar.child(
                    Button::new("markdown-render-large")
                        .label(language.text(Message::EditorRenderLarge))
                        .ghost()
                        .on_click(cx.listener(|view, _, _, cx| view.allow_large_document(cx))),
                )
            },
        )
        .into_any_element()
}

fn render_document(view: &MarkdownView, cx: &mut Context<'_, MarkdownView>) -> AnyElement {
    #[cfg(all(test, feature = "gpui-test-support"))]
    PAINTED_RUNS.with(|runs| runs.borrow_mut().clear());
    let language = cx.global::<Settings>().language;
    if view.parse_failed {
        return v_flex()
            .debug_selector(|| "markdown-parse-failed".to_owned())
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .text_color(cx.theme().foreground)
            .child(language.text(Message::EditorMarkdownParseFailed))
            .child(
                div()
                    .debug_selector(|| "markdown-switch-source".to_owned())
                    .child(
                        Button::new("markdown-switch-source-button")
                            .label(language.text(Message::EditorMarkdownSwitchSource))
                            .ghost()
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.toggle_mode(window, cx);
                            })),
                    ),
            )
            .into_any_element();
    }
    let Some(document) = view.document.clone() else {
        return v_flex()
            .debug_selector(|| "markdown-loading".to_owned())
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .text_color(cx.theme().muted_foreground)
            .child(language.text(Message::EditorMarkdownLoading))
            .child(
                div()
                    .h(crate::app_shell::ui_scale::px(2.0))
                    .w(crate::app_shell::ui_scale::px(120.0))
                    .rounded_full()
                    .bg(cx.theme().accent.opacity(0.35)),
            )
            .into_any_element();
    };
    if document.blocks().is_empty() {
        return v_flex()
            .debug_selector(|| "markdown-empty".to_owned())
            .size_full()
            .items_center()
            .justify_center()
            .text_color(cx.theme().muted_foreground)
            .child(language.text(Message::EditorMarkdownEmpty))
            .into_any_element();
    }
    let owner = cx.entity().downgrade();
    view.text_layouts.borrow_mut().clear();
    let scroll = view.scroll.clone();
    let block_scrolls = view.block_scrolls.clone();
    let block_count = document.blocks().len();
    let snapshot_range = if view.snapshot_window.is_empty() {
        0..block_count.min(32)
    } else {
        let start = view
            .snapshot_window
            .start
            .saturating_sub(4)
            .min(block_count);
        let end = view.snapshot_window.end.saturating_add(4).min(block_count);
        start..end
    };
    let outcomes = view.renderer.outcomes_snapshot(snapshot_range);
    let code_highlights = view.code_highlights.clone();
    let zoom = view.zoom as f32 / 1_000.0;
    div()
        .id("markdown-render")
        .size_full()
        .px_4()
        // 大纲浮层不参与行宽分配，但正文内容必须预留等宽安全区避免被遮挡。
        .when(view.outline, |element| {
            element.pr(crate::app_shell::ui_scale::px(240.0))
        })
        .flex()
        .flex_col()
        .min_h_0()
        .child(
            gpui::list(scroll, move |index, window, cx| {
                let Some(block) = document.blocks().get(index) else {
                    return div().into_any_element();
                };
                let outcome = outcomes.get(&block.id()).cloned();
                match outcome {
                    Some(MarkdownBlockOutcome::Rendered(prepared)) => render_block(
                        prepared.as_ref(),
                        &document,
                        index,
                        zoom,
                        &block_scrolls,
                        &code_highlights,
                        &owner,
                        window,
                        cx,
                    ),
                    Some(MarkdownBlockOutcome::Fallback { source, .. }) => div()
                        .id(("markdown-block-fallback", index))
                        .font_family(cx.theme().mono_font_family.clone())
                        .whitespace_nowrap()
                        .child(source.to_string())
                        .into_any_element(),
                    None => div()
                        .id(("markdown-block-pending", index))
                        .min_h(px(24.0 * zoom * crate::app_shell::ui_scale::ui_scale()))
                        .into_any_element(),
                }
            })
            .flex_1()
            .min_h_0(),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_block(
    block: &MarkdownBlock,
    document: &MarkdownDocument,
    index: usize,
    zoom: f32,
    scrolls: &RefCell<HashMap<usize, ScrollHandle>>,
    code_highlights: &CodeHighlights,
    owner: &WeakEntity<MarkdownView>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    if !block_projection_valid(document, block) {
        return block_source_fallback(block, document, index, cx);
    }
    let theme = cx.theme().clone();
    let mut next_nested_code = 0usize;
    let block_selector = format!("markdown-block-{index}");
    let base = div()
        .id(("markdown-block", index))
        .debug_selector(move || block_selector.clone())
        .w_full()
        .max_w(px(900.0 * zoom * crate::app_shell::ui_scale::ui_scale()))
        .mx_auto()
        .py(px(6.0 * zoom * crate::app_shell::ui_scale::ui_scale()))
        .text_size(px(16.0 * zoom * super::super::super::ui_scale::ui_scale()))
        .line_height(relative(1.55))
        .text_color(theme.foreground);
    match block.kind() {
        MarkdownBlockKind::FrontMatter => div().into_any_element(),
        MarkdownBlockKind::ThematicBreak => base
            .child(
                div()
                    .h(crate::app_shell::ui_scale::px(1.0))
                    .w_full()
                    .bg(theme.border),
            )
            .into_any_element(),
        MarkdownBlockKind::Code(code) => {
            let scroll = scrolls.borrow_mut().entry(index).or_default().clone();
            let id = SharedString::from(format!("markdown-code-{index}"));
            let source = code.source().to_owned();
            let segments = vec![LayoutSegment {
                local: 0..source.len(),
                visible: block.visible_range(),
            }];
            let selection = owner.update(cx, |view, _| view.selection).ok().flatten();
            let font = gpui::Font {
                family: theme.mono_font_family.clone(),
                ..gpui::Font::default()
            };
            let spans = code_highlights
                .get(&(index, 0))
                .cloned()
                .unwrap_or_default();
            let runs =
                code_block_runs(&source, &spans, &font, theme.foreground, &cx.theme().colors);
            let runs = highlight_selected_runs(runs, &segments, selection, theme.selection);
            let styled = StyledText::new(SharedString::from(source)).with_runs(runs);
            let _ = owner.update(cx, |view, _| {
                view.register_text_layout(id.to_string(), styled.layout().clone(), segments);
            });
            let content = div()
                .id(("markdown-code-scroll", index))
                .overflow_x_scroll()
                .track_scroll(&scroll)
                .child(div().whitespace_nowrap().child(styled))
                .into_any_element();
            let content = selection_container(id, content, owner);
            base.child(
                div()
                    .w_full()
                    .rounded(crate::app_shell::ui_scale::px(5.0))
                    .bg(theme.muted)
                    .p_3()
                    .font_family(theme.mono_font_family.clone())
                    .child(content),
            )
            .into_any_element()
        }
        MarkdownBlockKind::Math => {
            let source = document
                .visible_text()
                .get(block.visible_range())
                .unwrap_or_default()
                .to_owned();
            let settings = cx.global::<Settings>();
            let color = settings.editor_theme.foreground;
            let scale = window.scale_factor();
            let image = owner
                .update(cx, |view, cx| {
                    let key = view.ensure_formula(
                        index,
                        &source,
                        true,
                        18.0 * crate::app_shell::ui_scale::ui_scale(),
                        scale,
                        color,
                        owner,
                        cx,
                    );
                    view.formula(key)
                })
                .ok()
                .flatten();
            base.child(if let Some(image) = image {
                // 位图按设备像素生成，显示宽度除回窗口 scale，避免高 DPI 放大。
                let pixels = image.size(0);
                let (width, _) = logical_formula_size(
                    i32::from(pixels.width) as f32,
                    i32::from(pixels.height) as f32,
                    scale,
                );
                gpui::img(image)
                    .w(px(width))
                    .max_w_full()
                    .object_fit(gpui::ObjectFit::Contain)
                    .into_any_element()
            } else {
                div()
                    .font_family(theme.mono_font_family.clone())
                    .child(source)
                    .into_any_element()
            })
            .into_any_element()
        }
        MarkdownBlockKind::Html(fragment) => {
            let content = render_html_fragment(
                fragment,
                block,
                document,
                zoom,
                &format!("markdown-html-{index}"),
                owner,
                window,
                cx,
            );
            base.child(content).into_any_element()
        }
        _ => {
            let font_size = match block.kind() {
                MarkdownBlockKind::Heading(depth) => 28.0 - (*depth as f32 - 1.0).min(5.0) * 2.0,
                _ => 16.0,
            };
            let content = match block.structure() {
                Some(MarkdownStructure::List(list)) => {
                    let mut rows = v_flex().w_full().gap_1();
                    let prefix = format!("markdown-list-item-{}", block.id().index());
                    for (item_index, item) in list.items().iter().enumerate() {
                        rows = rows.child(render_list_item(
                            item,
                            item_index,
                            &format!("{prefix}-{}", item.depth()),
                            block,
                            document,
                            zoom,
                            code_highlights,
                            owner,
                            window,
                            cx,
                            &mut next_nested_code,
                        ));
                    }
                    rows.into_any_element()
                }
                Some(MarkdownStructure::Table(table)) => {
                    let scroll = scrolls.borrow_mut().entry(index).or_default().clone();
                    let mut rows = v_flex();
                    for (row_index, row) in table.rows().iter().enumerate() {
                        let mut cells = h_flex();
                        for (column, cell) in row.cells().iter().enumerate() {
                            let alignment = table.alignments().get(column).copied();
                            cells = cells.child(
                                div()
                                    .w(px(160.0 * zoom * crate::app_shell::ui_scale::ui_scale()))
                                    .flex_shrink_0()
                                    .p_2()
                                    .border_1()
                                    .border_color(theme.border)
                                    .text_align(match alignment {
                                        Some(slterm_document::MarkdownAlignment::Right) => {
                                            gpui::TextAlign::Right
                                        }
                                        Some(slterm_document::MarkdownAlignment::Center) => {
                                            gpui::TextAlign::Center
                                        }
                                        _ => gpui::TextAlign::Left,
                                    })
                                    .when(row.header(), |cell| cell.font_semibold().bg(theme.muted))
                                    .child(rich_text(
                                        SharedString::from(format!(
                                            "markdown-table-cell-{index}-{row_index}-{column}"
                                        )),
                                        cell.inlines(),
                                        block,
                                        document,
                                        owner,
                                        window,
                                        cx,
                                    )),
                            );
                        }
                        rows = rows.child(cells);
                    }
                    div()
                        .id(("markdown-table-scroll", index))
                        .overflow_x_scroll()
                        .track_scroll(&scroll)
                        .child(rows)
                        .into_any_element()
                }
                Some(MarkdownStructure::Quote(nested)) => render_nested_blocks(
                    nested,
                    &format!("markdown-quote-{index}"),
                    block,
                    document,
                    zoom,
                    code_highlights,
                    owner,
                    window,
                    cx,
                    &mut next_nested_code,
                ),
                None => rich_text(
                    SharedString::from(format!("markdown-inline-{index}")),
                    block.inlines(),
                    block,
                    document,
                    owner,
                    window,
                    cx,
                ),
            };
            let framed = match block.kind() {
                MarkdownBlockKind::Quote | MarkdownBlockKind::Alert(_) => {
                    base.border_l_2().border_color(theme.border).pl_3()
                }
                _ => base,
            };
            // 脚注定义块带名称标记，与正文中的上标引用共享同一锚点。
            let footnote = if matches!(block.kind(), MarkdownBlockKind::Footnote) {
                document
                    .anchors()
                    .iter()
                    .find(|anchor| {
                        anchor.block() == block.id()
                            && anchor.kind() == MarkdownAnchorKind::Footnote
                    })
                    .map(|anchor| {
                        format!(
                            "[^{}]",
                            anchor.id().strip_prefix("fn-").unwrap_or(anchor.id())
                        )
                    })
            } else {
                None
            };
            framed
                .when_some(footnote, |element, marker| {
                    element.child(
                        div()
                            .debug_selector({
                                let selector = format!("markdown-footnote-marker-{index}");
                                move || selector.clone()
                            })
                            .text_size(px(font_size
                                * 0.75
                                * zoom
                                * crate::app_shell::ui_scale::ui_scale()))
                            .text_color(theme.muted_foreground)
                            .child(marker),
                    )
                })
                .text_size(px(font_size
                    * zoom
                    * crate::app_shell::ui_scale::ui_scale()))
                .when(
                    matches!(block.kind(), MarkdownBlockKind::Heading(_)),
                    |block| block.font_semibold(),
                )
                .child(content)
                .into_any_element()
        }
    }
}

/// 围栏代码块的语法 span → 显式 TextRun；未知语言只有前景色。
fn code_block_runs(
    source: &str,
    spans: &[(std::ops::Range<usize>, String)],
    font: &gpui::Font,
    foreground: gpui::Hsla,
    colors: &gpui_component::ThemeColor,
) -> Vec<gpui::TextRun> {
    let mut runs = Vec::new();
    let mut cursor = 0usize;
    let push = |runs: &mut Vec<gpui::TextRun>, text: &str, color: gpui::Hsla| {
        if text.is_empty() {
            return;
        }
        #[cfg(all(test, feature = "gpui-test-support"))]
        PAINTED_RUNS.with(|probe| probe.borrow_mut().push((text.to_owned(), color)));
        runs.push(gpui::TextRun {
            len: text.len(),
            font: font.clone(),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        });
    };
    for (range, capture) in spans {
        if range.start < cursor
            || range.start >= range.end
            || range.end > source.len()
            || !source.is_char_boundary(range.start)
            || !source.is_char_boundary(range.end)
        {
            continue;
        }
        push(&mut runs, &source[cursor..range.start], foreground);
        push(
            &mut runs,
            &source[range.start..range.end],
            capture_color(colors, capture),
        );
        cursor = range.end;
    }
    push(&mut runs, &source[cursor..], foreground);
    if runs.is_empty() {
        push(&mut runs, source, foreground);
    }
    runs
}

/// 引用与列表项内的块按真实类型渲染；行内文本仍共享同一块选区映射。
#[allow(clippy::too_many_arguments)]
fn render_nested_blocks(
    blocks: &[MarkdownNestedBlock],
    id_prefix: &str,
    block: &MarkdownBlock,
    document: &MarkdownDocument,
    zoom: f32,
    code_highlights: &CodeHighlights,
    owner: &WeakEntity<MarkdownView>,
    window: &mut Window,
    cx: &mut App,
    next_nested_code: &mut usize,
) -> AnyElement {
    let mut container = v_flex().w_full().gap_1();
    for (index, nested) in blocks.iter().enumerate() {
        let selector = format!("{id_prefix}-{index}");
        container = container.child(
            div()
                .debug_selector({
                    let selector = selector.clone();
                    move || selector.clone()
                })
                .child(render_nested_block(
                    nested,
                    &selector,
                    block,
                    document,
                    zoom,
                    code_highlights,
                    owner,
                    window,
                    cx,
                    next_nested_code,
                )),
        );
    }
    container.into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_nested_block(
    nested: &MarkdownNestedBlock,
    id_prefix: &str,
    block: &MarkdownBlock,
    document: &MarkdownDocument,
    zoom: f32,
    code_highlights: &CodeHighlights,
    owner: &WeakEntity<MarkdownView>,
    window: &mut Window,
    cx: &mut App,
    next_nested_code: &mut usize,
) -> AnyElement {
    let theme = cx.theme().clone();
    match nested {
        MarkdownNestedBlock::Paragraph { inlines } => rich_text(
            SharedString::from(id_prefix.to_owned()),
            inlines,
            block,
            document,
            owner,
            window,
            cx,
        ),
        MarkdownNestedBlock::Heading { inlines, depth } => {
            let content = rich_text(
                SharedString::from(id_prefix.to_owned()),
                inlines,
                block,
                document,
                owner,
                window,
                cx,
            );
            div()
                .font_semibold()
                .text_size(px((24.0
                    - f32::from((*depth).saturating_sub(1).min(4)) * 2.0)
                    * zoom
                    * crate::app_shell::ui_scale::ui_scale()))
                .child(content)
                .into_any_element()
        }
        MarkdownNestedBlock::Code(code) => {
            let local = *next_nested_code;
            *next_nested_code += 1;
            let selector = format!("{id_prefix}-code");
            let source = code.source().to_owned();
            let font = gpui::Font {
                family: theme.mono_font_family.clone(),
                ..gpui::Font::default()
            };
            let spans = code_highlights
                .get(&(block.id().index(), local))
                .cloned()
                .unwrap_or_default();
            let runs =
                code_block_runs(&source, &spans, &font, theme.foreground, &cx.theme().colors);
            let styled = StyledText::new(SharedString::from(source)).with_runs(runs);
            div()
                .debug_selector(move || selector.clone())
                .w_full()
                .rounded(crate::app_shell::ui_scale::px(5.0))
                .bg(theme.muted)
                .p_2()
                .font_family(theme.mono_font_family.clone())
                .text_color(theme.foreground)
                .child(styled)
                .into_any_element()
        }
        MarkdownNestedBlock::Html(fragment) => render_html_fragment(
            fragment, block, document, zoom, id_prefix, owner, window, cx,
        ),
        MarkdownNestedBlock::Table(table) => {
            render_nested_table(table, id_prefix, block, document, owner, window, cx)
        }
        MarkdownNestedBlock::Math { source } => {
            let settings = cx.global::<Settings>();
            let color = settings.editor_theme.foreground;
            let scale = window.scale_factor();
            let image = owner
                .update(cx, |view, cx| {
                    let key = view.ensure_formula(
                        block.id().index(),
                        source,
                        true,
                        18.0 * crate::app_shell::ui_scale::ui_scale(),
                        scale,
                        color,
                        owner,
                        cx,
                    );
                    view.formula(key)
                })
                .ok()
                .flatten();
            if let Some(image) = image {
                let pixels = image.size(0);
                let (width, _) = logical_formula_size(
                    i32::from(pixels.width) as f32,
                    i32::from(pixels.height) as f32,
                    scale,
                );
                gpui::img(image)
                    .w(px(width))
                    .max_w_full()
                    .object_fit(gpui::ObjectFit::Contain)
                    .into_any_element()
            } else {
                div()
                    .font_family(theme.mono_font_family.clone())
                    .child(source.clone())
                    .into_any_element()
            }
        }
        MarkdownNestedBlock::List(list) => {
            let mut rows = v_flex().w_full().gap_1();
            for (index, item) in list.items().iter().enumerate() {
                rows = rows.child(render_list_item(
                    item,
                    index,
                    id_prefix,
                    block,
                    document,
                    zoom,
                    code_highlights,
                    owner,
                    window,
                    cx,
                    next_nested_code,
                ));
            }
            rows.into_any_element()
        }
        MarkdownNestedBlock::Quote(blocks) => div()
            .w_full()
            .border_l_2()
            .border_color(theme.border)
            .pl_3()
            .child(render_nested_blocks(
                blocks,
                id_prefix,
                block,
                document,
                zoom,
                code_highlights,
                owner,
                window,
                cx,
                next_nested_code,
            ))
            .into_any_element(),
        MarkdownNestedBlock::ThematicBreak => div()
            .my_1()
            .h(crate::app_shell::ui_scale::px(1.0))
            .w_full()
            .bg(theme.border)
            .into_any_element(),
    }
}

#[allow(clippy::too_many_arguments)]
fn render_nested_table(
    table: &MarkdownTable,
    id_prefix: &str,
    block: &MarkdownBlock,
    document: &MarkdownDocument,
    owner: &WeakEntity<MarkdownView>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let theme = cx.theme().clone();
    let mut rows = v_flex();
    for (row_index, row) in table.rows().iter().enumerate() {
        let mut cells = h_flex();
        for (column, cell) in row.cells().iter().enumerate() {
            let alignment = table.alignments().get(column).copied();
            cells = cells.child(
                div()
                    .w(crate::app_shell::ui_scale::px(140.0))
                    .flex_shrink_0()
                    .p_1()
                    .border_1()
                    .border_color(theme.border)
                    .text_align(match alignment {
                        Some(slterm_document::MarkdownAlignment::Right) => gpui::TextAlign::Right,
                        Some(slterm_document::MarkdownAlignment::Center) => gpui::TextAlign::Center,
                        _ => gpui::TextAlign::Left,
                    })
                    .when(row.header(), |cell| cell.font_semibold().bg(theme.muted))
                    .child(rich_text(
                        SharedString::from(format!("{id_prefix}-table-{row_index}-{column}")),
                        cell.inlines(),
                        block,
                        document,
                        owner,
                        window,
                        cx,
                    )),
            );
        }
        rows = rows.child(cells);
    }
    rows.into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_list_item(
    item: &MarkdownListItem,
    item_index: usize,
    id_prefix: &str,
    block: &MarkdownBlock,
    document: &MarkdownDocument,
    zoom: f32,
    code_highlights: &CodeHighlights,
    owner: &WeakEntity<MarkdownView>,
    window: &mut Window,
    cx: &mut App,
    next_nested_code: &mut usize,
) -> AnyElement {
    let item_prefix = format!("{id_prefix}-{item_index}");
    let marker = match (item.checked(), item.ordinal()) {
        (Some(true), _) => "[x]".to_owned(),
        (Some(false), _) => "[ ]".to_owned(),
        (None, Some(ordinal)) => format!("{ordinal}."),
        (None, None) => "•".to_owned(),
    };
    let mut children = v_flex().flex_1().min_w_0();
    if !item.blocks().is_empty() {
        children = children.child(render_nested_blocks(
            item.blocks(),
            &item_prefix,
            block,
            document,
            zoom,
            code_highlights,
            owner,
            window,
            cx,
            next_nested_code,
        ));
    }
    for (child_index, child) in item.children().iter().enumerate() {
        children = children.child(div().pl_4().child(render_list_item(
            child,
            child_index,
            &format!("{item_prefix}-child"),
            block,
            document,
            zoom,
            code_highlights,
            owner,
            window,
            cx,
            next_nested_code,
        )));
    }
    h_flex()
        .w_full()
        .items_start()
        .gap_2()
        .child(
            div()
                .min_w(crate::app_shell::ui_scale::px(28.0))
                .child(marker),
        )
        .child(children)
        .into_any_element()
}

fn selection_container(
    id: SharedString,
    content: AnyElement,
    owner: &WeakEntity<MarkdownView>,
) -> AnyElement {
    let selection_id = id.to_string();
    let selection_selector = format!("markdown-selection-{selection_id}");
    let down_owner = owner.clone();
    let down_id = selection_id.clone();
    let move_owner = owner.clone();
    let move_id = selection_id.clone();
    let up_owner = owner.clone();
    div()
        .id(SharedString::from(selection_selector.clone()))
        .debug_selector(move || selection_selector.clone())
        .cursor_text()
        .on_mouse_down(gpui::MouseButton::Left, move |event, window, cx| {
            let _ = down_owner.update(cx, |view, cx| {
                view.begin_text_selection(&down_id, event.position, window, cx);
            });
        })
        .on_mouse_move(move |event, _, cx| {
            let _ = move_owner.update(cx, |view, _| {
                if event.pressed_button == Some(gpui::MouseButton::Left) {
                    view.extend_text_selection(&move_id, event.position);
                } else {
                    view.end_text_selection();
                }
            });
        })
        .on_mouse_up(gpui::MouseButton::Left, move |_, _, cx| {
            let _ = up_owner.update(cx, |view, _| view.end_text_selection());
        })
        .child(content)
        .into_any_element()
}

/// 行内文本片段：同一块在行内公式或图片处分段，分段按文档顺序排布。
struct InlineTextPiece {
    id: SharedString,
    text: String,
    runs: Vec<gpui::TextRun>,
    segments: Vec<LayoutSegment>,
    links: Vec<slterm_document::MarkdownLink>,
    link_ranges: Vec<std::ops::Range<usize>>,
}

impl InlineTextPiece {
    fn new(id: SharedString) -> Self {
        Self {
            id,
            text: String::new(),
            runs: Vec::new(),
            segments: Vec::new(),
            links: Vec::new(),
            link_ranges: Vec::new(),
        }
    }

    fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    fn into_element(self, owner: &WeakEntity<MarkdownView>, cx: &mut App) -> AnyElement {
        let selection = owner.update(cx, |view, _| view.selection).ok().flatten();
        let runs =
            highlight_selected_runs(self.runs, &self.segments, selection, cx.theme().selection);
        let styled = StyledText::new(SharedString::from(self.text)).with_runs(runs);
        // TextLayout 克隆共享测量状态；注册实际绘制实例，鼠标命中才有 prepaint 边界。
        let _ = owner.update(cx, |view, _| {
            view.register_text_layout(self.id.to_string(), styled.layout().clone(), self.segments);
        });
        let content = if self.links.is_empty() {
            styled.into_any_element()
        } else {
            let link_owner = owner.clone();
            let links = self.links;
            InteractiveText::new(self.id.clone(), styled)
                .on_click(self.link_ranges, move |index, _, cx| {
                    let Some(link) = links.get(index).cloned() else {
                        return;
                    };
                    let _ =
                        link_owner.update(cx, |_, cx| cx.emit(MarkdownViewEvent::OpenLink(link)));
                })
                .into_any_element()
        };
        selection_container(self.id, content, owner)
    }
}

/// 当前片段入列，并为后续文本准备新片段身份。
fn flush_inline_piece(
    parts: &mut Vec<AnyElement>,
    piece: &mut InlineTextPiece,
    base: &str,
    owner: &WeakEntity<MarkdownView>,
    cx: &mut App,
) {
    let current = std::mem::replace(
        piece,
        InlineTextPiece::new(SharedString::from(format!("{base}-{}", parts.len()))),
    );
    if !current.is_empty() {
        parts.push(current.into_element(owner, cx));
    }
}

/// 行内图片只占原位盒子：未加载时显示替代文本，点击才请求资源。
fn inline_image_element(
    alt: &str,
    url: &str,
    block: &MarkdownBlock,
    owner: &WeakEntity<MarkdownView>,
    cx: &mut App,
) -> AnyElement {
    let image = owner
        .update(cx, |view, cx| {
            view.ensure_image(block.id().index(), url, owner, cx);
            view.image(url)
        })
        .ok()
        .flatten();
    let placeholder = div()
        .p_1()
        .rounded(crate::app_shell::ui_scale::px(4.0))
        .border_1()
        .border_color(cx.theme().border)
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(if alt.is_empty() {
            url.to_owned()
        } else {
            alt.to_owned()
        });
    let image_owner = owner.clone();
    let image_url = url.to_owned();
    let selector = format!("markdown-image-{url}");
    div()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector.clone())
        .flex_shrink_0()
        .cursor_pointer()
        .on_click(move |_, _, cx| {
            let _ = image_owner.update(cx, |view, cx| {
                view.load_image_on_click(&image_url, &image_owner, cx);
            });
        })
        .child(if let Some(image) = image {
            gpui::img(image)
                .max_h(crate::app_shell::ui_scale::px(160.0))
                .max_w_full()
                .object_fit(gpui::ObjectFit::Contain)
                .into_any_element()
        } else {
            placeholder.into_any_element()
        })
        .into_any_element()
}

/// 行内公式盒子与文字同序排布，宽度按窗口 scale 校正。
fn inline_formula_element(
    image: std::sync::Arc<gpui::RenderImage>,
    scale_factor: f32,
) -> AnyElement {
    let pixels = image.size(0);
    let (width, _) = logical_formula_size(
        i32::from(pixels.width) as f32,
        i32::from(pixels.height) as f32,
        scale_factor,
    );
    div()
        .debug_selector(|| "markdown-inline-formula".to_owned())
        .flex_shrink_0()
        .mb(crate::app_shell::ui_scale::px(2.0))
        .child(
            gpui::img(image)
                .w(px(width))
                .object_fit(gpui::ObjectFit::Contain),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn rich_text(
    id: SharedString,
    inlines: &[MarkdownInline],
    block: &MarkdownBlock,
    document: &MarkdownDocument,
    owner: &WeakEntity<MarkdownView>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    // 行内可见范围在投影阶段已统一为块可见文本坐标，渲染只加块起点。
    let sequence_base = block.visible_range().start;
    let math_color = cx.global::<Settings>().editor_theme.foreground;
    let focused_link = owner
        .update(cx, |view, _| view.focused_link.clone())
        .ok()
        .flatten();
    let scale_factor = window.scale_factor();
    let base_id = id.to_string();
    let mut parts: Vec<AnyElement> = Vec::new();
    let mut piece = InlineTextPiece::new(id.clone());
    for inline in inlines {
        if inline.kind() == MarkdownInlineKind::Image {
            flush_inline_piece(&mut parts, &mut piece, &base_id, owner, cx);
            parts.push(inline_image_element(
                inline.text(),
                inline.url().unwrap_or_default(),
                block,
                owner,
                cx,
            ));
            continue;
        }
        if inline.kind() == MarkdownInlineKind::Math {
            let image = owner
                .update(cx, |view, cx| {
                    let key = view.ensure_formula(
                        block.id().index(),
                        inline.text(),
                        false,
                        16.0 * crate::app_shell::ui_scale::ui_scale(),
                        scale_factor,
                        math_color,
                        owner,
                        cx,
                    );
                    view.formula(key)
                })
                .ok()
                .flatten();
            if let Some(image) = image {
                flush_inline_piece(&mut parts, &mut piece, &base_id, owner, cx);
                parts.push(inline_formula_element(image, scale_factor));
                continue;
            }
        }
        let value = inline.text();
        if value.is_empty() {
            continue;
        }
        let start = piece.text.len();
        piece.text.push_str(value);
        let mut run = window.text_style().to_run(value.len());
        // 显式颜色：GPUI 默认 run 颜色为黑色，不能依赖 ambient 文本样式。
        run.color = cx.theme().foreground;
        let style = inline.style();
        if style.strong {
            run.font.weight = gpui::FontWeight::SEMIBOLD;
        }
        if style.emphasis {
            run.font.style = gpui::FontStyle::Italic;
        }
        if style.strikethrough {
            run.strikethrough = Some(gpui::StrikethroughStyle {
                thickness: crate::app_shell::ui_scale::px(1.0),
                color: None,
            });
        }
        if inline.kind() == MarkdownInlineKind::Code || style.kbd {
            run.font.family = cx.theme().mono_font_family.clone();
            run.background_color = Some(cx.theme().muted);
        }
        if let Some(url) = inline.url() {
            run.color = cx.theme().link;
            run.underline = Some(gpui::UnderlineStyle {
                thickness: crate::app_shell::ui_scale::px(1.0),
                color: Some(cx.theme().link),
                wavy: false,
            });
            if let Some(link) = document
                .links()
                .iter()
                .find(|link| link.block() == block.id() && link.url() == url)
            {
                if focused_link.as_ref() == Some(link) {
                    run.background_color = Some(cx.theme().selection);
                }
                piece.link_ranges.push(start..piece.text.len());
                piece.links.push(link.clone());
            }
        }
        piece.segments.push(LayoutSegment {
            local: start..piece.text.len(),
            visible: sequence_base + inline.visible_range().start
                ..sequence_base + inline.visible_range().end,
        });
        #[cfg(all(test, feature = "gpui-test-support"))]
        PAINTED_RUNS.with(|runs| runs.borrow_mut().push((value.to_owned(), run.color)));
        piece.runs.push(run);
    }
    if parts.is_empty() {
        return piece.into_element(owner, cx);
    }
    flush_inline_piece(&mut parts, &mut piece, &base_id, owner, cx);
    if parts.len() == 1 {
        return parts.pop().expect("已有片段");
    }
    // 行内盒子与相邻文本同序排布，允许在盒子边界换行。
    h_flex()
        .w_full()
        .flex_wrap()
        .items_center()
        .children(parts)
        .into_any_element()
}

fn render_outline(view: &MarkdownView, cx: &mut Context<'_, MarkdownView>) -> AnyElement {
    let language = cx.global::<Settings>().language;
    let Some(document) = view.document.clone() else {
        return div().into_any_element();
    };
    let mut headings = v_flex()
        .id("markdown-outline-list")
        .size_full()
        .overflow_y_scroll()
        .p_2()
        .gap_1();
    if document.outline().is_empty() {
        headings = headings.child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(language.text(Message::EditorNoHeadings)),
        );
    }
    for (index, heading) in document.outline().iter().enumerate() {
        let block = heading.block();
        // 按标题深度缩进，让大纲保留文档层级。
        let indent = f32::from(heading.depth().saturating_sub(1)) * 12.0;
        headings = headings.child(
            div().pl(crate::app_shell::ui_scale::px(indent)).child(
                Button::new(("markdown-heading", index))
                    .debug_selector(move || format!("markdown-heading-{index}"))
                    .label(heading.text().to_owned())
                    .ghost()
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.scroll_to_block(block, cx);
                    })),
            ),
        );
    }
    // 大纲是覆盖在正文右侧的浮层，不参与内容行宽分配。
    v_flex()
        .id("markdown-outline")
        .debug_selector(|| "markdown-outline".to_owned())
        .absolute()
        .top(crate::app_shell::ui_scale::px(0.0))
        .right(crate::app_shell::ui_scale::px(0.0))
        .bottom(crate::app_shell::ui_scale::px(0.0))
        .w(crate::app_shell::ui_scale::px(240.0))
        .flex_shrink_0()
        .bg(cx.theme().background)
        .border_l_1()
        .border_color(cx.theme().border)
        .child(
            div()
                .h(crate::app_shell::ui_scale::px(32.0))
                .px_3()
                .flex()
                .items_center()
                .text_xs()
                .font_semibold()
                .child(language.text(Message::EditorOutline)),
        )
        .child(headings)
        .into_any_element()
}
