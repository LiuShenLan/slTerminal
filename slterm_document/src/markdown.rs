//! Comrak AST 的不可变文档投影；不依赖 GPUI 或外部 I/O。

use std::collections::HashMap;
use std::ops::Range;

use comrak::nodes::{AlertType, AstNode, NodeValue};
use comrak::{Arena, Options};
use unicode_normalization::UnicodeNormalization as _;

use crate::markdown_html::MarkdownHtmlFragment;
use crate::{LanguageId, LanguageRegistry};

/// 当前投影内的块身份；不得持久化到其他 revision。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BlockId(usize);

impl BlockId {
    pub const fn index(self) -> usize {
        self.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownCodeBlock {
    language: LanguageId,
    source: String,
}

impl MarkdownCodeBlock {
    pub const fn language(&self) -> LanguageId {
        self.language
    }

    pub fn source(&self) -> &str {
        &self.source
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkdownAlertKind {
    Note,
    Tip,
    Important,
    Warning,
    Caution,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MarkdownBlockKind {
    Paragraph,
    Heading(u8),
    List,
    Quote,
    Alert(MarkdownAlertKind),
    ThematicBreak,
    Code(MarkdownCodeBlock),
    Table,
    Footnote,
    Math,
    FrontMatter,
    Html(MarkdownHtmlFragment),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MarkdownStyle {
    pub strong: bool,
    pub emphasis: bool,
    pub strikethrough: bool,
    pub subscript: bool,
    pub superscript: bool,
    pub kbd: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkdownInlineKind {
    Text,
    Code,
    Math,
    Image,
    FootnoteReference,
    LineBreak,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownInline {
    kind: MarkdownInlineKind,
    text: String,
    style: MarkdownStyle,
    url: Option<String>,
    source_range: Range<usize>,
    /// 范围相对当前块的可见文本；图片与脚注引用为空范围。
    visible_range: Range<usize>,
}

impl MarkdownInline {
    pub const fn kind(&self) -> MarkdownInlineKind {
        self.kind
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub const fn style(&self) -> &MarkdownStyle {
        &self.style
    }

    pub fn url(&self) -> Option<&str> {
        self.url.as_deref()
    }

    pub fn source_range(&self) -> Range<usize> {
        self.source_range.clone()
    }

    pub fn visible_range(&self) -> Range<usize> {
        self.visible_range.clone()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MarkdownStructure {
    List(MarkdownList),
    Table(MarkdownTable),
    /// 引用块内的有序子块；每项保持自身块类型。
    Quote(Vec<MarkdownNestedBlock>),
}

/// 引用与列表项内的嵌套块；只服务渲染结构，不另建可见文本来源。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MarkdownNestedBlock {
    Paragraph {
        inlines: Vec<MarkdownInline>,
    },
    Heading {
        depth: u8,
        inlines: Vec<MarkdownInline>,
    },
    Code(MarkdownCodeBlock),
    Html(MarkdownHtmlFragment),
    Table(MarkdownTable),
    Math {
        source: String,
    },
    List(MarkdownList),
    Quote(Vec<MarkdownNestedBlock>),
    ThematicBreak,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownList {
    items: Vec<MarkdownListItem>,
}

impl MarkdownList {
    pub fn items(&self) -> &[MarkdownListItem] {
        &self.items
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownListItem {
    ordinal: Option<usize>,
    checked: Option<bool>,
    depth: usize,
    blocks: Vec<MarkdownNestedBlock>,
    children: Vec<MarkdownListItem>,
}

impl MarkdownListItem {
    pub const fn ordinal(&self) -> Option<usize> {
        self.ordinal
    }

    pub const fn checked(&self) -> Option<bool> {
        self.checked
    }

    pub const fn depth(&self) -> usize {
        self.depth
    }

    /// 列表项自身内容的块序列；嵌套列表仍归 `children`。
    pub fn blocks(&self) -> &[MarkdownNestedBlock] {
        &self.blocks
    }

    pub fn children(&self) -> &[MarkdownListItem] {
        &self.children
    }
}

enum NestedEntry<'a> {
    Block(&'a MarkdownNestedBlock),
    Item(&'a MarkdownListItem),
}

/// 嵌套块前序只读迭代器；引用与列表项内容及子列表按文档顺序展开。
pub struct MarkdownNestedBlocks<'a> {
    stack: Vec<NestedEntry<'a>>,
}

impl<'a> MarkdownNestedBlocks<'a> {
    pub fn new(blocks: &'a [MarkdownNestedBlock]) -> Self {
        Self {
            stack: blocks.iter().rev().map(NestedEntry::Block).collect(),
        }
    }
}

impl<'a> Iterator for MarkdownNestedBlocks<'a> {
    type Item = &'a MarkdownNestedBlock;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            match self.stack.pop()? {
                NestedEntry::Item(item) => {
                    self.stack
                        .extend(item.children().iter().rev().map(NestedEntry::Item));
                    self.stack
                        .extend(item.blocks().iter().rev().map(NestedEntry::Block));
                }
                NestedEntry::Block(block) => {
                    match block {
                        MarkdownNestedBlock::Quote(blocks) => self
                            .stack
                            .extend(blocks.iter().rev().map(NestedEntry::Block)),
                        MarkdownNestedBlock::List(list) => self
                            .stack
                            .extend(list.items().iter().rev().map(NestedEntry::Item)),
                        _ => {}
                    }
                    return Some(block);
                }
            }
        }
    }
}

impl MarkdownStructure {
    /// 结构内全部嵌套块的前序只读遍历；表格没有嵌套块。
    pub fn nested_blocks(&self) -> MarkdownNestedBlocks<'_> {
        let stack = match self {
            MarkdownStructure::List(list) => {
                list.items().iter().rev().map(NestedEntry::Item).collect()
            }
            MarkdownStructure::Quote(blocks) => {
                blocks.iter().rev().map(NestedEntry::Block).collect()
            }
            MarkdownStructure::Table(_) => Vec::new(),
        };
        MarkdownNestedBlocks { stack }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkdownAlignment {
    None,
    Left,
    Right,
    Center,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownTable {
    alignments: Vec<MarkdownAlignment>,
    rows: Vec<MarkdownTableRow>,
}

impl MarkdownTable {
    pub fn alignments(&self) -> &[MarkdownAlignment] {
        &self.alignments
    }

    pub fn rows(&self) -> &[MarkdownTableRow] {
        &self.rows
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownTableRow {
    header: bool,
    cells: Vec<MarkdownTableCell>,
}

impl MarkdownTableRow {
    pub const fn header(&self) -> bool {
        self.header
    }

    pub fn cells(&self) -> &[MarkdownTableCell] {
        &self.cells
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownTableCell {
    inlines: Vec<MarkdownInline>,
}

impl MarkdownTableCell {
    pub fn inlines(&self) -> &[MarkdownInline] {
        &self.inlines
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownBlock {
    id: BlockId,
    kind: MarkdownBlockKind,
    structure: Option<MarkdownStructure>,
    inlines: Vec<MarkdownInline>,
    source_range: Range<usize>,
    visible_range: Range<usize>,
}

impl MarkdownBlock {
    pub const fn id(&self) -> BlockId {
        self.id
    }

    pub const fn kind(&self) -> &MarkdownBlockKind {
        &self.kind
    }

    pub fn source_range(&self) -> Range<usize> {
        self.source_range.clone()
    }

    pub fn visible_range(&self) -> Range<usize> {
        self.visible_range.clone()
    }

    pub fn inlines(&self) -> &[MarkdownInline] {
        &self.inlines
    }

    pub fn structure(&self) -> Option<&MarkdownStructure> {
        self.structure.as_ref()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownHeading {
    text: String,
    depth: u8,
    block: BlockId,
    anchor: String,
}

impl MarkdownHeading {
    pub fn text(&self) -> &str {
        &self.text
    }

    pub const fn depth(&self) -> u8 {
        self.depth
    }

    pub const fn block(&self) -> BlockId {
        self.block
    }

    pub fn anchor(&self) -> &str {
        &self.anchor
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkdownAnchorKind {
    Heading,
    Footnote,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownAnchor {
    id: String,
    block: BlockId,
    kind: MarkdownAnchorKind,
}

impl MarkdownAnchor {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub const fn block(&self) -> BlockId {
        self.block
    }

    pub const fn kind(&self) -> MarkdownAnchorKind {
        self.kind
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownLink {
    block: BlockId,
    url: String,
    fragment: Option<String>,
    target: Option<BlockId>,
}

impl MarkdownLink {
    pub const fn block(&self) -> BlockId {
        self.block
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn fragment(&self) -> Option<&str> {
        self.fragment.as_deref()
    }

    pub const fn target(&self) -> Option<BlockId> {
        self.target
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownSearchMatch {
    range: Range<usize>,
    block: BlockId,
}

impl MarkdownSearchMatch {
    pub fn range(&self) -> Range<usize> {
        self.range.clone()
    }

    pub const fn block(&self) -> BlockId {
        self.block
    }
}

/// 大纲、查找、链接和阅读锚点共享的一次性 AST 投影。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MarkdownDocument {
    blocks: Vec<MarkdownBlock>,
    headings: Vec<MarkdownHeading>,
    anchors: Vec<MarkdownAnchor>,
    links: Vec<MarkdownLink>,
    visible_text: String,
}

impl MarkdownDocument {
    pub fn parse(source: &str) -> Self {
        let arena = Arena::new();
        let mut options = markdown_options();
        let mut root = comrak::parse_document(&arena, source, &options);
        let invalid_front_matter = root.children().any(|node| match &node.data.borrow().value {
            NodeValue::FrontMatter(content) => !valid_front_matter(content),
            _ => false,
        });
        if invalid_front_matter {
            // front matter 只是可选解释；失败必须关闭该扩展并从原文重新解析。
            options.extension.front_matter_delimiter = None;
            root = comrak::parse_document(&arena, source, &options);
        }
        let mut projection = Projection::default();
        for node in root.children() {
            projection.block(source, node);
        }
        projection.finish()
    }

    pub fn blocks(&self) -> &[MarkdownBlock] {
        &self.blocks
    }

    pub fn headings(&self) -> &[MarkdownHeading] {
        &self.headings
    }

    /// 大纲只是标题表的只读视图，不重新遍历源码或 AST。
    pub fn outline(&self) -> &[MarkdownHeading] {
        self.headings()
    }

    pub fn anchors(&self) -> &[MarkdownAnchor] {
        &self.anchors
    }

    pub fn links(&self) -> &[MarkdownLink] {
        &self.links
    }

    pub fn visible_text(&self) -> &str {
        &self.visible_text
    }

    pub fn resolve_anchor(&self, anchor: &str) -> Option<BlockId> {
        let anchor = anchor.strip_prefix('#').unwrap_or(anchor);
        self.anchors
            .iter()
            .find(|candidate| candidate.id == anchor)
            .map(|anchor| anchor.block)
    }

    pub fn find_literal(&self, query: &str) -> Vec<MarkdownSearchMatch> {
        if query.is_empty() {
            return Vec::new();
        }
        // 块按可见区间顺序排列：匹配扫描只前进块游标，避免每个匹配重扫全部块。
        let mut next_block = 0;
        self.visible_text
            .match_indices(query)
            .filter_map(|(start, matched)| {
                while self
                    .blocks
                    .get(next_block)
                    .is_some_and(|block| start >= block.visible_range.end)
                {
                    next_block += 1;
                }
                let end = start + matched.len();
                let block = self.blocks.get(next_block).filter(|block| {
                    block.visible_range.start <= start && end <= block.visible_range.end
                })?;
                Some(MarkdownSearchMatch {
                    range: start..end,
                    block: block.id,
                })
            })
            .collect()
    }
}

#[derive(Default)]
struct Projection {
    blocks: Vec<MarkdownBlock>,
    headings: Vec<MarkdownHeading>,
    anchors: Vec<MarkdownAnchor>,
    links: Vec<MarkdownLink>,
    footnote_anchors: HashMap<String, String>,
    footnote_links: Vec<(usize, String)>,
    visible_text: String,
    anchor_counts: HashMap<String, usize>,
}

impl Projection {
    fn block<'a>(&mut self, source: &str, node: &'a AstNode<'a>) {
        let id = BlockId(self.blocks.len());
        let source_range = source_range(source, node);
        let kind = block_kind(node);
        let (visible, inlines, structure) = match &kind {
            MarkdownBlockKind::Code(code) => (code.source.clone(), Vec::new(), None),
            MarkdownBlockKind::FrontMatter => (String::new(), Vec::new(), None),
            MarkdownBlockKind::Html(fragment) => (fragment.visible_text(), Vec::new(), None),
            _ => project_block(source, node),
        };
        if matches!(kind, MarkdownBlockKind::Heading(_)) {
            let base = anchor_base(&visible);
            let anchor = self.unique_anchor(base);
            self.anchors.push(MarkdownAnchor {
                id: anchor.clone(),
                block: id,
                kind: MarkdownAnchorKind::Heading,
            });
            self.headings.push(MarkdownHeading {
                text: visible.clone(),
                depth: heading_depth(node),
                block: id,
                anchor,
            });
        }
        if let NodeValue::FootnoteDefinition(definition) = &node.data.borrow().value {
            let base = format!("fn-{}", anchor_base(&definition.name));
            let anchor = self.unique_anchor(base.clone());
            self.footnote_anchors
                .entry(base)
                .or_insert_with(|| anchor.clone());
            self.anchors.push(MarkdownAnchor {
                id: anchor,
                block: id,
                kind: MarkdownAnchorKind::Footnote,
            });
        }
        let mut html = InlineHtmlState::default();
        collect_links(
            node,
            id,
            &mut self.links,
            &mut self.footnote_links,
            &mut html,
        );
        if let MarkdownBlockKind::Html(fragment) = &kind {
            push_fragment_links(id, fragment, &mut self.links);
        }
        if let Some(structure) = &structure {
            collect_structure_links(id, structure, &mut self.links);
        }
        if !visible.is_empty() && !self.visible_text.is_empty() {
            self.visible_text.push('\n');
        }
        let visible_start = self.visible_text.len();
        self.visible_text.push_str(&visible);
        let visible_range = visible_start..self.visible_text.len();
        self.blocks.push(MarkdownBlock {
            id,
            kind,
            inlines,
            structure,
            source_range,
            visible_range,
        });
    }

    fn unique_anchor(&mut self, base: String) -> String {
        let count = self.anchor_counts.entry(base.clone()).or_insert(0);
        let anchor = if *count == 0 {
            base
        } else {
            format!("{base}-{count}")
        };
        *count += 1;
        anchor
    }

    fn finish(mut self) -> MarkdownDocument {
        for (index, base) in &self.footnote_links {
            if let Some(anchor) = self.footnote_anchors.get(base)
                && let Some(link) = self.links.get_mut(*index)
            {
                link.fragment = Some(anchor.clone());
                link.url = format!("#{anchor}");
            }
        }
        for link in &mut self.links {
            link.target = link.fragment.as_deref().and_then(|fragment| {
                self.anchors
                    .iter()
                    .find(|anchor| anchor.id == fragment)
                    .map(|anchor| anchor.block)
            });
        }
        MarkdownDocument {
            blocks: self.blocks,
            headings: self.headings,
            anchors: self.anchors,
            links: self.links,
            visible_text: self.visible_text,
        }
    }
}

fn markdown_options() -> Options<'static> {
    let mut options = Options::default();
    options.extension.strikethrough = true;
    options.extension.table = true;
    options.extension.autolink = true;
    options.extension.tasklist = true;
    options.extension.footnotes = true;
    options.extension.alerts = true;
    options.extension.math_dollars = true;
    options.extension.front_matter_delimiter = Some("---".to_owned());
    options
}

fn valid_front_matter(content: &str) -> bool {
    const MAX_FRONT_MATTER_BYTES: usize = 64 * 1024;
    if content.len() > MAX_FRONT_MATTER_BYTES {
        return false;
    }
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);
    let Some(opening_end) = content.find('\n') else {
        return false;
    };
    let Some(relative_end) = content[opening_end..].rfind("\n---") else {
        return false;
    };
    let yaml = &content[opening_end + 1..opening_end + relative_end];
    let mut validator = YamlValidator::default();
    yaml_rust2::parser::Parser::new_from_str(yaml)
        .load(&mut validator, true)
        .is_ok()
        && !validator.exceeded
}

#[derive(Default)]
struct YamlValidator {
    events: usize,
    depth: usize,
    exceeded: bool,
}

impl yaml_rust2::parser::EventReceiver for YamlValidator {
    fn on_event(&mut self, event: yaml_rust2::parser::Event) {
        const MAX_YAML_EVENTS: usize = 4096;
        const MAX_YAML_DEPTH: usize = 64;
        use yaml_rust2::parser::Event;
        self.events = self.events.saturating_add(1);
        match event {
            Event::MappingStart(..) | Event::SequenceStart(..) => {
                self.depth = self.depth.saturating_add(1);
            }
            Event::MappingEnd | Event::SequenceEnd => {
                self.depth = self.depth.saturating_sub(1);
            }
            _ => {}
        }
        // 只消费事件；别名不展开，标签不反序列化，正文不进入值对象。
        self.exceeded |= self.events > MAX_YAML_EVENTS || self.depth > MAX_YAML_DEPTH;
    }
}

fn block_kind<'a>(node: &'a AstNode<'a>) -> MarkdownBlockKind {
    match &node.data.borrow().value {
        NodeValue::Heading(heading) => MarkdownBlockKind::Heading(heading.level),
        NodeValue::Paragraph if display_math(node).is_some() => MarkdownBlockKind::Math,
        NodeValue::Paragraph => MarkdownBlockKind::Paragraph,
        NodeValue::List(_) | NodeValue::Item(_) | NodeValue::TaskItem(_) => MarkdownBlockKind::List,
        NodeValue::BlockQuote | NodeValue::MultilineBlockQuote(_) => MarkdownBlockKind::Quote,
        NodeValue::Alert(alert) => MarkdownBlockKind::Alert(match alert.alert_type {
            AlertType::Note => MarkdownAlertKind::Note,
            AlertType::Tip => MarkdownAlertKind::Tip,
            AlertType::Important => MarkdownAlertKind::Important,
            AlertType::Warning => MarkdownAlertKind::Warning,
            AlertType::Caution => MarkdownAlertKind::Caution,
        }),
        NodeValue::ThematicBreak => MarkdownBlockKind::ThematicBreak,
        NodeValue::CodeBlock(code) => {
            let alias = code.info.split_whitespace().next().unwrap_or_default();
            let language = LanguageRegistry::new()
                .for_markdown_alias(alias)
                .unwrap_or(LanguageId::PlainText);
            MarkdownBlockKind::Code(MarkdownCodeBlock {
                language,
                source: code.literal.clone(),
            })
        }
        NodeValue::Table(_) => MarkdownBlockKind::Table,
        NodeValue::FootnoteDefinition(_) => MarkdownBlockKind::Footnote,
        NodeValue::FrontMatter(_) => MarkdownBlockKind::FrontMatter,
        NodeValue::HtmlBlock(html) => {
            MarkdownBlockKind::Html(crate::markdown_html::project(&html.literal))
        }
        _ => MarkdownBlockKind::Paragraph,
    }
}

fn heading_depth(node: &AstNode<'_>) -> u8 {
    match &node.data.borrow().value {
        NodeValue::Heading(heading) => heading.level,
        _ => 0,
    }
}

fn display_math<'a>(node: &'a AstNode<'a>) -> Option<String> {
    let mut children = node.children();
    let child = children.next()?;
    if children.next().is_some() {
        return None;
    }
    match &child.data.borrow().value {
        NodeValue::Math(math) if math.display_math => Some(math.literal.clone()),
        _ => None,
    }
}

#[derive(Default)]
struct InlineHtmlState {
    suppressed: Vec<String>,
}

impl InlineHtmlState {
    /// 危险标签内的安全外观节点同样不可成为可见文本或链接事实。
    fn accepts(&mut self, tag: &crate::markdown_html::InlineHtml) -> bool {
        if tag.closing {
            if let Some(index) = self.suppressed.iter().rposition(|name| name == &tag.name) {
                self.suppressed.truncate(index);
            }
            false
        } else if tag.dangerous {
            self.suppressed.push(tag.name.clone());
            false
        } else {
            self.suppressed.is_empty()
        }
    }
}

#[derive(Default)]
struct RenderInlineState {
    html: InlineHtmlState,
    style: MarkdownStyle,
    html_styles: Vec<String>,
    html_links: Vec<String>,
    markdown_link: Option<String>,
}

impl RenderInlineState {
    fn current_url(&self) -> Option<String> {
        self.html_links
            .last()
            .cloned()
            .or_else(|| self.markdown_link.clone())
    }

    fn refresh_html_style(&mut self) {
        self.style.subscript = self.html_styles.iter().any(|name| name == "sub");
        self.style.superscript = self.html_styles.iter().any(|name| name == "sup");
        self.style.kbd = self.html_styles.iter().any(|name| name == "kbd");
    }
}

/// 顶层块投影：结构块与可见文本在同一遍生成，嵌套行内范围统一相对于块可见文本。
fn project_block<'a>(
    source: &str,
    node: &'a AstNode<'a>,
) -> (String, Vec<MarkdownInline>, Option<MarkdownStructure>) {
    let mut visible = String::new();
    let mut inlines = Vec::new();
    let mut state = RenderInlineState::default();
    if let Some(math) = display_math(node) {
        push_inline(
            source,
            node,
            MarkdownInlineKind::Math,
            math,
            &state,
            &mut visible,
            &mut inlines,
        );
        return (visible, inlines, None);
    }
    let structure = match &node.data.borrow().value {
        NodeValue::List(_) => Some(MarkdownStructure::List(build_list(
            source,
            node,
            0,
            &mut visible,
        ))),
        NodeValue::Table(_) => Some(MarkdownStructure::Table(build_table(
            source,
            node,
            &mut visible,
        ))),
        NodeValue::BlockQuote | NodeValue::MultilineBlockQuote(_) => Some(
            MarkdownStructure::Quote(build_nested_blocks(source, node, &mut visible)),
        ),
        _ => {
            project_inline_node(source, node, &mut state, &mut visible, &mut inlines);
            None
        }
    };
    (visible, inlines, structure)
}

/// 纯可见分隔符：结构层使用，不生成可渲染行内运行。
fn push_separator_text(visible: &mut String, blank_line: bool) -> bool {
    if visible.is_empty() || visible.ends_with('\n') {
        return false;
    }
    visible.push_str(if blank_line { "\n\n" } else { "\n" });
    true
}

/// 块边界进入可见文本；引用/列表项内的多段内容不得粘成一句。
fn push_block_separator(visible: &mut String, inlines: &mut Vec<MarkdownInline>, blank_line: bool) {
    let start = visible.len();
    if !push_separator_text(visible, blank_line) {
        return;
    }
    inlines.push(MarkdownInline {
        kind: MarkdownInlineKind::LineBreak,
        text: visible[start..].to_owned(),
        style: MarkdownStyle::default(),
        url: None,
        source_range: 0..0,
        visible_range: start..visible.len(),
    });
}

fn project_inline_node<'a>(
    source: &str,
    node: &'a AstNode<'a>,
    state: &mut RenderInlineState,
    visible: &mut String,
    inlines: &mut Vec<MarkdownInline>,
) {
    if let NodeValue::HtmlInline(raw) = &node.data.borrow().value {
        let Some(tag) = crate::markdown_html::inline_tag(raw) else {
            return;
        };
        let accepted = state.html.accepts(&tag);
        if accepted && tag.line_break {
            push_inline(
                source,
                node,
                MarkdownInlineKind::LineBreak,
                "\n".to_owned(),
                state,
                visible,
                inlines,
            );
        }
        if tag.closing {
            if state.html.suppressed.is_empty() {
                if tag.name == "a" {
                    state.html_links.pop();
                }
                if let Some(index) = state.html_styles.iter().rposition(|name| name == &tag.name) {
                    state.html_styles.truncate(index);
                    state.refresh_html_style();
                }
            }
            return;
        }
        if !accepted {
            return;
        }
        if matches!(tag.name.as_str(), "sub" | "sup" | "kbd") {
            state.html_styles.push(tag.name);
            state.refresh_html_style();
        }
        if let Some(url) = tag.link {
            state.html_links.push(url);
        }
        return;
    }
    if !state.html.suppressed.is_empty() {
        return;
    }
    match &node.data.borrow().value {
        NodeValue::Text(text) => push_inline(
            source,
            node,
            MarkdownInlineKind::Text,
            text.to_string(),
            state,
            visible,
            inlines,
        ),
        NodeValue::Code(code) => push_inline(
            source,
            node,
            MarkdownInlineKind::Code,
            code.literal.clone(),
            state,
            visible,
            inlines,
        ),
        NodeValue::Math(math) => push_inline(
            source,
            node,
            MarkdownInlineKind::Math,
            math.literal.clone(),
            state,
            visible,
            inlines,
        ),
        NodeValue::SoftBreak | NodeValue::LineBreak => push_inline(
            source,
            node,
            MarkdownInlineKind::LineBreak,
            "\n".to_owned(),
            state,
            visible,
            inlines,
        ),
        NodeValue::Image(image) => {
            let mut alt = String::new();
            for child in node.children() {
                collect_visible_text(child, &mut alt, &mut InlineHtmlState::default());
            }
            let start = visible.len();
            inlines.push(MarkdownInline {
                kind: MarkdownInlineKind::Image,
                text: alt,
                style: state.style,
                url: Some(image.url.clone()),
                source_range: source_range(source, node),
                visible_range: start..start,
            });
            return;
        }
        NodeValue::FootnoteReference(reference) => {
            // 脚注引用必须作为可见上标标记进入正文与查找事实。
            let marker = format!("[^{}]", reference.name);
            let start = visible.len();
            visible.push_str(&marker);
            let end = visible.len();
            inlines.push(MarkdownInline {
                kind: MarkdownInlineKind::FootnoteReference,
                text: marker,
                style: state.style,
                url: Some(format!("#fn-{}", anchor_base(&reference.name))),
                source_range: source_range(source, node),
                visible_range: start..end,
            });
            return;
        }
        NodeValue::Link(link) => {
            let previous = state.markdown_link.replace(link.url.clone());
            for child in node.children() {
                project_inline_node(source, child, state, visible, inlines);
            }
            state.markdown_link = previous;
            return;
        }
        NodeValue::Emph | NodeValue::Strong | NodeValue::Strikethrough => {
            let field = match &node.data.borrow().value {
                NodeValue::Emph => &mut state.style.emphasis,
                NodeValue::Strong => &mut state.style.strong,
                NodeValue::Strikethrough => &mut state.style.strikethrough,
                _ => unreachable!(),
            };
            let previous = *field;
            *field = true;
            for child in node.children() {
                project_inline_node(source, child, state, visible, inlines);
            }
            match &node.data.borrow().value {
                NodeValue::Emph => state.style.emphasis = previous,
                NodeValue::Strong => state.style.strong = previous,
                NodeValue::Strikethrough => state.style.strikethrough = previous,
                _ => unreachable!(),
            }
            return;
        }
        NodeValue::CodeBlock(code) => {
            push_block_separator(visible, inlines, false);
            push_inline(
                source,
                node,
                MarkdownInlineKind::Code,
                code.literal.clone(),
                state,
                visible,
                inlines,
            );
            return;
        }
        NodeValue::HtmlBlock(html) => {
            push_block_separator(visible, inlines, false);
            let fragment = crate::markdown_html::project(&html.literal);
            let text = fragment.visible_text();
            if !text.is_empty() {
                push_inline(
                    source,
                    node,
                    MarkdownInlineKind::Text,
                    text,
                    state,
                    visible,
                    inlines,
                );
            }
            return;
        }
        NodeValue::Table(_) => {
            push_block_separator(visible, inlines, false);
            let mut text = String::new();
            collect_visible_text(node, &mut text, &mut InlineHtmlState::default());
            if !text.is_empty() {
                push_inline(
                    source,
                    node,
                    MarkdownInlineKind::Text,
                    text,
                    state,
                    visible,
                    inlines,
                );
            }
            return;
        }
        NodeValue::Paragraph
        | NodeValue::Heading(_)
        | NodeValue::BlockQuote
        | NodeValue::MultilineBlockQuote(_)
        | NodeValue::List(_)
        | NodeValue::Item(_)
        | NodeValue::TaskItem(_)
        | NodeValue::Alert(_) => {
            push_block_separator(visible, inlines, true);
            for child in node.children() {
                project_inline_node(source, child, state, visible, inlines);
            }
            return;
        }
        _ => {}
    }
    for child in node.children() {
        project_inline_node(source, child, state, visible, inlines);
    }
}

/// 段落/标题只收集自身行内运行；可见文本由调用方提前推入分隔符。
fn project_paragraph_inlines<'a>(
    source: &str,
    node: &'a AstNode<'a>,
    visible: &mut String,
) -> Vec<MarkdownInline> {
    let mut inlines = Vec::new();
    let mut state = RenderInlineState::default();
    for child in node.children() {
        project_inline_node(source, child, &mut state, visible, &mut inlines);
    }
    inlines
}

fn build_nested_child<'a>(
    source: &str,
    child: &'a AstNode<'a>,
    visible: &mut String,
) -> MarkdownNestedBlock {
    if let Some(math) = display_math(child) {
        push_separator_text(visible, true);
        visible.push_str(&math);
        return MarkdownNestedBlock::Math { source: math };
    }
    match &child.data.borrow().value {
        NodeValue::Paragraph => {
            push_separator_text(visible, true);
            MarkdownNestedBlock::Paragraph {
                inlines: project_paragraph_inlines(source, child, visible),
            }
        }
        NodeValue::Heading(_) => {
            push_separator_text(visible, true);
            MarkdownNestedBlock::Heading {
                depth: heading_depth(child),
                inlines: project_paragraph_inlines(source, child, visible),
            }
        }
        NodeValue::CodeBlock(_) => {
            push_separator_text(visible, false);
            match block_kind(child) {
                MarkdownBlockKind::Code(code) => {
                    visible.push_str(code.source());
                    MarkdownNestedBlock::Code(code)
                }
                _ => MarkdownNestedBlock::Paragraph {
                    inlines: Vec::new(),
                },
            }
        }
        NodeValue::HtmlBlock(html) => {
            push_separator_text(visible, false);
            let fragment = crate::markdown_html::project(&html.literal);
            visible.push_str(fragment.visible_text().as_str());
            MarkdownNestedBlock::Html(fragment)
        }
        NodeValue::Table(_) => MarkdownNestedBlock::Table(build_table(source, child, visible)),
        NodeValue::List(_) => MarkdownNestedBlock::List(build_list(source, child, 0, visible)),
        NodeValue::BlockQuote | NodeValue::MultilineBlockQuote(_) => {
            MarkdownNestedBlock::Quote(build_nested_blocks(source, child, visible))
        }
        NodeValue::ThematicBreak => MarkdownNestedBlock::ThematicBreak,
        _ => MarkdownNestedBlock::Paragraph {
            inlines: project_paragraph_inlines(source, child, visible),
        },
    }
}

fn build_table<'a>(source: &str, node: &'a AstNode<'a>, visible: &mut String) -> MarkdownTable {
    push_separator_text(visible, false);
    let NodeValue::Table(table) = &node.data.borrow().value else {
        return MarkdownTable {
            alignments: Vec::new(),
            rows: Vec::new(),
        };
    };
    let alignments = table
        .alignments
        .iter()
        .map(|alignment| match alignment {
            comrak::nodes::TableAlignment::None => MarkdownAlignment::None,
            comrak::nodes::TableAlignment::Left => MarkdownAlignment::Left,
            comrak::nodes::TableAlignment::Right => MarkdownAlignment::Right,
            comrak::nodes::TableAlignment::Center => MarkdownAlignment::Center,
        })
        .collect();
    let rows = node
        .children()
        .filter_map(|row| {
            let header = match &row.data.borrow().value {
                NodeValue::TableRow(header) => *header,
                _ => return None,
            };
            let cells = row
                .children()
                .map(|cell| MarkdownTableCell {
                    inlines: project_paragraph_inlines(source, cell, visible),
                })
                .collect();
            Some(MarkdownTableRow { header, cells })
        })
        .collect();
    MarkdownTable { alignments, rows }
}

/// 子块分类保持真实类型；未知块只按段落行内文本降级。
fn build_nested_blocks<'a>(
    source: &str,
    node: &'a AstNode<'a>,
    visible: &mut String,
) -> Vec<MarkdownNestedBlock> {
    push_separator_text(visible, true);
    node.children()
        .map(|child| build_nested_child(source, child, visible))
        .collect()
}

fn build_list<'a>(
    source: &str,
    list: &'a AstNode<'a>,
    depth: usize,
    visible: &mut String,
) -> MarkdownList {
    push_separator_text(visible, true);
    let NodeValue::List(metadata) = &list.data.borrow().value else {
        return MarkdownList { items: Vec::new() };
    };
    let items = list
        .children()
        .enumerate()
        .map(|(index, item)| {
            push_separator_text(visible, true);
            let checked = match &item.data.borrow().value {
                NodeValue::TaskItem(task) => Some(task.symbol.is_some()),
                _ => None,
            };
            let ordinal = (metadata.list_type == comrak::nodes::ListType::Ordered)
                .then_some(metadata.start + index);
            let mut blocks = Vec::new();
            let mut children = Vec::new();
            for child in item.children() {
                if matches!(child.data.borrow().value, NodeValue::List(_)) {
                    children.extend(build_list(source, child, depth + 1, visible).items);
                    continue;
                }
                blocks.push(build_nested_child(source, child, visible));
            }
            MarkdownListItem {
                ordinal,
                checked,
                depth,
                blocks,
                children,
            }
        })
        .collect();
    MarkdownList { items }
}

fn push_inline(
    source: &str,
    node: &AstNode<'_>,
    kind: MarkdownInlineKind,
    text: String,
    state: &RenderInlineState,
    visible: &mut String,
    inlines: &mut Vec<MarkdownInline>,
) {
    let start = visible.len();
    visible.push_str(&text);
    let end = visible.len();
    inlines.push(MarkdownInline {
        kind,
        text,
        style: state.style,
        url: state.current_url(),
        source_range: source_range(source, node),
        visible_range: start..end,
    });
}

fn collect_visible_text<'a>(
    node: &'a AstNode<'a>,
    output: &mut String,
    html: &mut InlineHtmlState,
) {
    if let NodeValue::HtmlInline(raw) = &node.data.borrow().value {
        if let Some(tag) = crate::markdown_html::inline_tag(raw)
            && html.accepts(&tag)
            && tag.line_break
        {
            output.push('\n');
        }
        return;
    }
    if !html.suppressed.is_empty() {
        return;
    }
    match &node.data.borrow().value {
        NodeValue::Text(text) => output.push_str(text),
        NodeValue::Code(code) => output.push_str(&code.literal),
        NodeValue::Math(math) => output.push_str(&math.literal),
        NodeValue::SoftBreak | NodeValue::LineBreak => output.push('\n'),
        // 图片 alt、URL、原始 HTML 和脚注标记不是普通可见正文查找事实。
        NodeValue::Image(_) | NodeValue::HtmlInline(_) | NodeValue::FootnoteReference(_) => {
            return;
        }
        _ => {}
    }
    for child in node.children() {
        collect_visible_text(child, output, html);
    }
}

fn collect_links<'a>(
    node: &'a AstNode<'a>,
    block: BlockId,
    links: &mut Vec<MarkdownLink>,
    footnote_links: &mut Vec<(usize, String)>,
    html: &mut InlineHtmlState,
) {
    if let NodeValue::HtmlInline(raw) = &node.data.borrow().value {
        if let Some(tag) = crate::markdown_html::inline_tag(raw)
            && html.accepts(&tag)
            && let Some(url) = tag.link
        {
            let fragment = url
                .strip_prefix('#')
                .filter(|fragment| !fragment.is_empty())
                .map(str::to_owned);
            links.push(MarkdownLink {
                block,
                url,
                fragment,
                target: None,
            });
        }
    } else {
        if !html.suppressed.is_empty() {
            return;
        }
        if let NodeValue::Link(link) = &node.data.borrow().value {
            let fragment = link
                .url
                .strip_prefix('#')
                .filter(|fragment| !fragment.is_empty())
                .map(str::to_owned);
            links.push(MarkdownLink {
                block,
                url: link.url.clone(),
                fragment,
                target: None,
            });
        }
        if let NodeValue::FootnoteReference(reference) = &node.data.borrow().value {
            let fragment = format!("fn-{}", anchor_base(&reference.name));
            let index = links.len();
            links.push(MarkdownLink {
                block,
                url: format!("#{fragment}"),
                fragment: Some(fragment.clone()),
                target: None,
            });
            footnote_links.push((index, fragment));
        }
    }
    for child in node.children() {
        collect_links(child, block, links, footnote_links, html);
    }
}

fn push_fragment_links(
    block: BlockId,
    fragment: &MarkdownHtmlFragment,
    links: &mut Vec<MarkdownLink>,
) {
    for url in fragment.links() {
        let fragment_name = url
            .strip_prefix('#')
            .filter(|fragment| !fragment.is_empty())
            .map(str::to_owned);
        links.push(MarkdownLink {
            block,
            url: url.clone(),
            fragment: fragment_name,
            target: None,
        });
    }
}

fn collect_structure_links(
    block: BlockId,
    structure: &MarkdownStructure,
    links: &mut Vec<MarkdownLink>,
) {
    for nested in structure.nested_blocks() {
        if let MarkdownNestedBlock::Html(fragment) = nested {
            push_fragment_links(block, fragment, links);
        }
    }
}

fn source_range(source: &str, node: &AstNode<'_>) -> Range<usize> {
    let position = node.data.borrow().sourcepos;
    let start = source_position(source, position.start.line, position.start.column, false);
    let end = source_position(source, position.end.line, position.end.column, true);
    match (start, end) {
        (Some(start), Some(end)) if start <= end => start..end,
        _ => 0..0,
    }
}

fn source_position(source: &str, line: usize, column: usize, end: bool) -> Option<usize> {
    if line == 0 || column == 0 {
        return None;
    }
    let line_start = source
        .split_inclusive('\n')
        .take(line - 1)
        .map(str::len)
        .sum::<usize>();
    let offset = line_start + column - 1 + usize::from(end);
    (offset <= source.len() && source.is_char_boundary(offset)).then_some(offset)
}

fn anchor_base(text: &str) -> String {
    let mut anchor = String::new();
    let mut separator = false;
    for character in text.nfkc().flat_map(char::to_lowercase) {
        if character.is_alphanumeric() || matches!(character, '_' | '-') {
            if separator && !anchor.is_empty() {
                anchor.push('-');
            }
            separator = false;
            anchor.push(character);
        } else if character.is_whitespace() {
            separator = true;
        }
    }
    if anchor.is_empty() {
        "section".to_owned()
    } else {
        anchor
    }
}

#[cfg(test)]
mod tests;
