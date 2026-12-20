//! 安全 HTML 流渲染：唯一块内 ID、details 结构折叠与图片/链接接线。

use std::collections::HashMap;

use gpui::{
    AnyElement, App, InteractiveElement as _, InteractiveText, IntoElement, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, StyledImage as _, StyledText,
    WeakEntity, Window, div, px,
};
use gpui_component::{ActiveTheme as _, h_flex, v_flex};
use slterm_document::{
    MarkdownBlock, MarkdownDocument, MarkdownHtmlAttribute, MarkdownHtmlElement,
    MarkdownHtmlFragment, MarkdownHtmlNode, MarkdownHtmlTag,
};

use super::{MarkdownView, MarkdownViewEvent};
use crate::app_shell::config::Settings;
use crate::i18n::Message;

/// 安全 HTML 的样式继承：链接、上下标与 kbd 沿子树向下传递。
#[derive(Clone)]
struct HtmlInlineStyle {
    link: Option<String>,
    sub: bool,
    sup: bool,
    kbd: bool,
    bold: bool,
    zoom: f32,
}

impl Default for HtmlInlineStyle {
    fn default() -> Self {
        Self {
            link: None,
            sub: false,
            sup: false,
            kbd: false,
            bold: false,
            zoom: 1.0,
        }
    }
}

impl HtmlInlineStyle {
    fn with_zoom(mut self, zoom: f32) -> Self {
        self.zoom = zoom.max(0.0);
        self
    }
}

/// 安全 HTML 流中的一项：文本、行内盒子或独立块。
enum HtmlFlowItem {
    Text {
        text: String,
        style: HtmlInlineStyle,
    },
    Break,
    Inline(AnyElement),
    Block(AnyElement),
}

fn html_attribute(
    element: &MarkdownHtmlElement,
    select: impl Fn(&MarkdownHtmlAttribute) -> bool,
) -> Option<&MarkdownHtmlAttribute> {
    element
        .attributes()
        .iter()
        .find(|attribute| select(attribute))
}

fn html_image_url(element: &MarkdownHtmlElement) -> Option<String> {
    // srcset 优先；只消费选中的候选，其他候选保持未授权
    if let Some(MarkdownHtmlAttribute::SrcSet(candidates)) = html_attribute(element, |attribute| {
        matches!(attribute, MarkdownHtmlAttribute::SrcSet(_))
    }) && let Some(candidate) = candidates.first()
    {
        return Some(candidate.url().to_owned());
    }
    if let Some(MarkdownHtmlAttribute::Src(url)) = html_attribute(element, |attribute| {
        matches!(attribute, MarkdownHtmlAttribute::Src(_))
    }) {
        return Some(url.clone());
    }
    None
}

/// 图片盒子：选中候选经逐 URL 授权；点击才加载，尺寸来自净化属性。
fn html_image_element(
    element: &MarkdownHtmlElement,
    block: &MarkdownBlock,
    owner: &WeakEntity<MarkdownView>,
    index: usize,
    cx: &mut App,
) -> Option<AnyElement> {
    let url = html_image_url(element)?;
    let alt = html_attribute(element, |attribute| {
        matches!(attribute, MarkdownHtmlAttribute::Alt(_))
    })
    .map(|attribute| match attribute {
        MarkdownHtmlAttribute::Alt(value) => value.clone(),
        _ => String::new(),
    })
    .unwrap_or_default();
    let width = html_attribute(element, |attribute| {
        matches!(attribute, MarkdownHtmlAttribute::Width(_))
    })
    .map(|attribute| match attribute {
        MarkdownHtmlAttribute::Width(value) => *value,
        _ => 0,
    });
    let height = html_attribute(element, |attribute| {
        matches!(attribute, MarkdownHtmlAttribute::Height(_))
    })
    .map(|attribute| match attribute {
        MarkdownHtmlAttribute::Height(value) => *value,
        _ => 0,
    });
    let image = owner
        .update(cx, |view, cx| {
            view.ensure_image(block.id().index(), &url, owner, cx);
            view.image(&url)
        })
        .ok()
        .flatten();
    let mut placeholder = div()
        .p_1()
        .rounded(crate::app_shell::ui_scale::px(4.0))
        .border_1()
        .border_color(cx.theme().border)
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(if alt.is_empty() {
            url.clone()
        } else {
            alt.clone()
        });
    if let Some(width) = width {
        placeholder = placeholder.w(px(width as f32));
    }
    if let Some(height) = height {
        placeholder = placeholder.h(px(height as f32));
    }
    let image_owner = owner.clone();
    let image_url = url.clone();
    let selector = format!("markdown-html-image-{index}");
    Some(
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
                let mut element = gpui::img(image)
                    .max_h(crate::app_shell::ui_scale::px(160.0))
                    .max_w_full()
                    .object_fit(gpui::ObjectFit::Contain);
                if let Some(width) = width {
                    element = element.w(px(width as f32));
                }
                if let Some(height) = height {
                    element = element.h(px(height as f32));
                }
                element.into_any_element()
            } else {
                placeholder.into_any_element()
            })
            .into_any_element(),
    )
}

fn html_picture_element(
    element: &MarkdownHtmlElement,
    block: &MarkdownBlock,
    owner: &WeakEntity<MarkdownView>,
    index: usize,
    cx: &mut App,
) -> Option<AnyElement> {
    for child in element.children() {
        let MarkdownHtmlNode::Element(source) = child else {
            continue;
        };
        if source.tag() == MarkdownHtmlTag::Source && html_image_url(source).is_some() {
            return html_image_element(source, block, owner, index, cx);
        }
    }
    element.children().iter().find_map(|child| {
        let MarkdownHtmlNode::Element(image) = child else {
            return None;
        };
        (image.tag() == MarkdownHtmlTag::Img)
            .then(|| html_image_element(image, block, owner, index, cx))
            .flatten()
    })
}

#[derive(Default)]
struct HtmlFlowIds {
    next_image: usize,
    next_scope: usize,
    link_occurrences: HashMap<usize, usize>,
}

#[allow(clippy::too_many_arguments)]
fn html_flow_text(
    text: String,
    style: HtmlInlineStyle,
    id: SharedString,
    document: &MarkdownDocument,
    block: &MarkdownBlock,
    owner: &WeakEntity<MarkdownView>,
    window: &Window,
    cx: &mut App,
    ids: &mut HtmlFlowIds,
) -> Option<AnyElement> {
    if text.is_empty() {
        return None;
    }
    let mut run = window.text_style().to_run(text.len());
    run.color = cx.theme().foreground;
    if style.bold {
        run.font.weight = gpui::FontWeight::SEMIBOLD;
    }
    if style.kbd {
        run.font.family = cx.theme().mono_font_family.clone();
        run.background_color = Some(cx.theme().muted);
    }
    let mut link = None;
    if let Some(url) = style.link.as_deref() {
        run.color = cx.theme().link;
        run.underline = Some(gpui::UnderlineStyle {
            thickness: crate::app_shell::ui_scale::px(1.0),
            color: Some(cx.theme().link),
            wavy: false,
        });
        link = document
            .links()
            .iter()
            .find(|link| link.block() == block.id() && link.url() == url)
            .cloned();
    }
    let styled = StyledText::new(SharedString::from(text.clone())).with_runs(vec![run]);
    let link_selector = link.as_ref().and_then(|link| {
        document
            .links()
            .iter()
            .position(|candidate| candidate == link)
            .map(|position| {
                let occurrence = ids.link_occurrences.entry(position).or_insert(0);
                let selector = if *occurrence == 0 {
                    format!("markdown-html-link-{position}")
                } else {
                    format!("markdown-html-link-{position}-{occurrence}")
                };
                *occurrence += 1;
                selector
            })
    });
    let script_selector = format!("{id}-script");
    let content = if let Some(link) = link {
        let link_owner = owner.clone();
        let links = [link];
        InteractiveText::new(id, styled)
            .on_click(
                std::iter::once(0..text.len()).collect::<Vec<_>>(),
                move |index, _, cx| {
                    let Some(link) = links.get(index).cloned() else {
                        return;
                    };
                    let _ =
                        link_owner.update(cx, |_, cx| cx.emit(MarkdownViewEvent::OpenLink(link)));
                },
            )
            .into_any_element()
    } else {
        styled.into_any_element()
    };
    let mut wrapper = div();
    let script = style.sub || style.sup;
    if style.sub {
        // 位图文本运行不支持基线偏移，用相对定位与较小字号近似上下标。
        wrapper = wrapper
            .relative()
            .top(crate::app_shell::ui_scale::px(3.0))
            .text_size(px(12.0
                * style.zoom
                * crate::app_shell::ui_scale::ui_scale()));
    } else if style.sup {
        wrapper = wrapper
            .relative()
            .top(crate::app_shell::ui_scale::px(-5.0))
            .text_size(px(12.0
                * style.zoom
                * crate::app_shell::ui_scale::ui_scale()));
    }
    if let Some(selector) = link_selector {
        wrapper = wrapper.debug_selector(move || selector.clone());
    } else if script {
        wrapper = wrapper.debug_selector(move || script_selector.clone());
    }
    Some(wrapper.child(content).into_any_element())
}

/// 按文档顺序收集安全 HTML 节点；内联样式随子树继承。
#[allow(clippy::too_many_arguments)]
fn collect_html_flow(
    nodes: &[MarkdownHtmlNode],
    style: &HtmlInlineStyle,
    block: &MarkdownBlock,
    document: &MarkdownDocument,
    id_prefix: &str,
    owner: &WeakEntity<MarkdownView>,
    window: &Window,
    cx: &mut App,
    ids: &mut HtmlFlowIds,
    output: &mut Vec<HtmlFlowItem>,
) {
    for node in nodes {
        match node {
            MarkdownHtmlNode::Text(text) => {
                if !text.is_empty() {
                    output.push(HtmlFlowItem::Text {
                        text: text.clone(),
                        style: style.clone(),
                    });
                }
            }
            MarkdownHtmlNode::Placeholder => {}
            MarkdownHtmlNode::Element(element) => match element.tag() {
                MarkdownHtmlTag::Br => output.push(HtmlFlowItem::Break),
                MarkdownHtmlTag::Hr => output.push(HtmlFlowItem::Block(
                    div()
                        .my_2()
                        .h(crate::app_shell::ui_scale::px(1.0))
                        .w_full()
                        .bg(cx.theme().border)
                        .into_any_element(),
                )),
                MarkdownHtmlTag::Sub
                | MarkdownHtmlTag::Sup
                | MarkdownHtmlTag::Kbd
                | MarkdownHtmlTag::Summary => {
                    let mut style = style.clone();
                    match element.tag() {
                        MarkdownHtmlTag::Sub => style.sub = true,
                        MarkdownHtmlTag::Sup => style.sup = true,
                        MarkdownHtmlTag::Kbd => style.kbd = true,
                        MarkdownHtmlTag::Summary => style.bold = true,
                        _ => {}
                    }
                    collect_html_flow(
                        element.children(),
                        &style,
                        block,
                        document,
                        id_prefix,
                        owner,
                        window,
                        cx,
                        ids,
                        output,
                    );
                }
                MarkdownHtmlTag::A => {
                    let mut style = style.clone();
                    if let Some(MarkdownHtmlAttribute::Href(url)) =
                        html_attribute(element, |attribute| {
                            matches!(attribute, MarkdownHtmlAttribute::Href(_))
                        })
                    {
                        style.link = Some(url.clone());
                    }
                    collect_html_flow(
                        element.children(),
                        &style,
                        block,
                        document,
                        id_prefix,
                        owner,
                        window,
                        cx,
                        ids,
                        output,
                    );
                }
                MarkdownHtmlTag::Img => {
                    ids.next_image += 1;
                    if let Some(element) =
                        html_image_element(element, block, owner, ids.next_image, cx)
                    {
                        output.push(HtmlFlowItem::Inline(element));
                    }
                }
                MarkdownHtmlTag::Picture => {
                    ids.next_image += 1;
                    if let Some(element) =
                        html_picture_element(element, block, owner, ids.next_image, cx)
                    {
                        output.push(HtmlFlowItem::Inline(element));
                    }
                }
                MarkdownHtmlTag::Source => {}
                MarkdownHtmlTag::Details => {
                    output.push(HtmlFlowItem::Block(html_details_element(
                        element, block, document, style.zoom, id_prefix, owner, window, cx, ids,
                    )));
                }
            },
        }
    }
}

/// details 保留摘要与内容结构；closed 状态只显示摘要，且不收集不可见内容。
#[allow(clippy::too_many_arguments)] // 渲染上下文与块内 ID 状态均是调用方状态的显式传递。
fn html_details_element(
    element: &MarkdownHtmlElement,
    block: &MarkdownBlock,
    document: &MarkdownDocument,
    zoom: f32,
    id_prefix: &str,
    owner: &WeakEntity<MarkdownView>,
    window: &Window,
    cx: &mut App,
    ids: &mut HtmlFlowIds,
) -> AnyElement {
    let open = element
        .attributes()
        .iter()
        .any(|attribute| matches!(attribute, MarkdownHtmlAttribute::Open));
    let scope = ids.next_scope;
    ids.next_scope += 1;
    let prefix = if scope == 0 {
        id_prefix.to_owned()
    } else {
        format!("{id_prefix}-d{scope}")
    };
    let mut summary_items = Vec::new();
    let mut content_items = Vec::new();
    let style = HtmlInlineStyle::default().with_zoom(zoom);
    for child in element.children() {
        match child {
            MarkdownHtmlNode::Element(summary) if summary.tag() == MarkdownHtmlTag::Summary => {
                collect_html_flow(
                    summary.children(),
                    &style,
                    block,
                    document,
                    &prefix,
                    owner,
                    window,
                    cx,
                    ids,
                    &mut summary_items,
                );
            }
            other if open => collect_html_flow(
                std::slice::from_ref(other),
                &style,
                block,
                document,
                &prefix,
                owner,
                window,
                cx,
                ids,
                &mut content_items,
            ),
            _ => {}
        }
    }
    let mut body = v_flex().w_full().gap_1().child(html_flow_element(
        summary_items,
        block,
        document,
        &format!("{prefix}-summary"),
        owner,
        window,
        cx,
        ids,
    ));
    if open {
        body = body.child(html_flow_element(
            content_items,
            block,
            document,
            &format!("{prefix}-content"),
            owner,
            window,
            cx,
            ids,
        ));
    }
    let selector = format!("{prefix}-details");
    div()
        .debug_selector(move || selector.clone())
        .rounded(crate::app_shell::ui_scale::px(5.0))
        .border_1()
        .border_color(cx.theme().border)
        .p_2()
        .text_sm()
        .child(body)
        .into_any_element()
}

/// 行内项按可换行行序排布，块项独占一行。
#[allow(clippy::too_many_arguments)]
fn html_flow_element(
    items: Vec<HtmlFlowItem>,
    block: &MarkdownBlock,
    document: &MarkdownDocument,
    id_prefix: &str,
    owner: &WeakEntity<MarkdownView>,
    window: &Window,
    cx: &mut App,
    ids: &mut HtmlFlowIds,
) -> AnyElement {
    let mut parts: Vec<AnyElement> = Vec::new();
    let mut inline: Vec<AnyElement> = Vec::new();
    let mut inline_index = 0usize;
    let flush = |inline: &mut Vec<AnyElement>, parts: &mut Vec<AnyElement>| {
        if inline.is_empty() {
            return;
        }
        parts.push(
            h_flex()
                .w_full()
                .flex_wrap()
                .items_center()
                .children(std::mem::take(inline))
                .into_any_element(),
        );
    };
    for item in items {
        match item {
            HtmlFlowItem::Block(element) => {
                flush(&mut inline, &mut parts);
                parts.push(element);
            }
            HtmlFlowItem::Break => {
                // 满宽零高项把后续行内内容推到下一行
                inline.push(
                    div()
                        .w_full()
                        .h(crate::app_shell::ui_scale::px(0.0))
                        .flex_shrink_0()
                        .into_any_element(),
                );
            }
            HtmlFlowItem::Inline(element) => inline.push(element),
            HtmlFlowItem::Text { text, style } => {
                inline_index += 1;
                let id = SharedString::from(format!("{id_prefix}-text-{inline_index}"));
                if let Some(element) =
                    html_flow_text(text, style, id, document, block, owner, window, cx, ids)
                {
                    inline.push(element);
                }
            }
        }
    }
    flush(&mut inline, &mut parts);
    if parts.len() == 1 {
        return parts.pop().expect("HTML 流至少有一项");
    }
    v_flex().w_full().gap_1().children(parts).into_any_element()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_html_fragment(
    fragment: &MarkdownHtmlFragment,
    block: &MarkdownBlock,
    document: &MarkdownDocument,
    zoom: f32,
    id_prefix: &str,
    owner: &WeakEntity<MarkdownView>,
    window: &Window,
    cx: &mut App,
) -> AnyElement {
    let mut items = Vec::new();
    let mut ids = HtmlFlowIds::default();
    collect_html_flow(
        fragment.nodes(),
        &HtmlInlineStyle::default().with_zoom(zoom),
        block,
        document,
        id_prefix,
        owner,
        window,
        cx,
        &mut ids,
        &mut items,
    );
    let content = html_flow_element(
        items, block, document, id_prefix, owner, window, cx, &mut ids,
    );
    if fragment.is_degraded() {
        // 超限降级必须对用户可见，而不是静默丢结构
        let language = cx.global::<Settings>().language;
        return v_flex()
            .w_full()
            .gap_1()
            .child(content)
            .child(
                div()
                    .debug_selector(|| "markdown-html-degraded".to_owned())
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(language.text(Message::EditorHtmlLimited)),
            )
            .into_any_element();
    }
    content
}
