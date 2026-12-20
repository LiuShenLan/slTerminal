//! pulldown-latex 事件流到有界 Math arena。

use std::borrow::Cow;
use std::mem;

use pulldown_latex::event::{
    ArrayColumn, ColumnAlignment, Content, DelimiterSize, DelimiterType, EnvironmentFlow, Event,
    Font, Grouping, ScriptPosition, ScriptType, StateChange, Style, Visual,
};
use pulldown_latex::{Parser, Storage};

use super::ir::{
    AlignRange, AtomClass, ChildRange, ColumnAlign, DelimiterScale, FontVariant, MathArena,
    MathNode, MathStyle, MatrixRow, NodeId, ParsedFormula, RowRange, ScriptPlacement,
    StyleOverride,
};
use super::{MathError, MathErrorKind, MathLimits, validate};

pub(crate) fn parse_formula_source(
    source: &str,
    display: bool,
    limits: MathLimits,
) -> Result<ParsedFormula, MathError> {
    validate(source, limits)?;
    reject_ambiguous_row_breaks(source)?;
    let source = super::compile::brace_unbraced_fraction_arguments(source)
        .map(Cow::Owned)
        .unwrap_or(Cow::Borrowed(source));
    let style = if display {
        MathStyle::Display
    } else {
        MathStyle::Text
    };
    let presentation = substitute_unsupported_presentation(source.as_ref(), limits.max_depth)?;
    parse_normalized_formula(presentation.as_ref(), display, style, limits)
}

/// 矩阵里孤立的行尾反斜杠会被 TeX 当成空格接受，把多条被破坏的行静默压成一行。
/// 原始源码路径保留这种歧义源码的可见性；规范化传输路径另行处理。
fn reject_ambiguous_row_breaks(source: &str) -> Result<(), MathError> {
    let bytes = source.as_bytes();
    let mut environments = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' {
            at = super::validate::skip_comment(source, at);
            continue;
        }
        if bytes[at] != b'\\' {
            at += 1;
            continue;
        }
        let start = at;
        at += 1;
        if bytes.get(at) == Some(&b'\\') {
            at += 1;
            continue;
        }
        if bytes
            .get(at)
            .is_some_and(|byte| matches!(byte, b'\r' | b'\n'))
            && environments.iter().any(|structured| *structured)
        {
            return Err(MathError::new(MathErrorKind::Parse, start));
        }
        let end = at
            + source[at..]
                .bytes()
                .take_while(u8::is_ascii_alphabetic)
                .count();
        match &source[at..end] {
            "begin" | "end" => {
                if let Some(group) = brace_group(source, end) {
                    if &source[at..end] == "begin" {
                        let name = &source[group.clone()];
                        environments.push(
                            name.contains("matrix")
                                || name.contains("align")
                                || matches!(
                                    name,
                                    "array"
                                        | "cases"
                                        | "rcases"
                                        | "split"
                                        | "gathered"
                                        | "gather"
                                        | "multline"
                                ),
                        );
                    } else {
                        environments.pop();
                    }
                    at = group.end + 1;
                } else {
                    at = end;
                }
            }
            _ => at = end.max(at + usize::from(at < bytes.len())),
        }
    }
    Ok(())
}

fn parse_normalized_formula(
    source: &str,
    display: bool,
    style: MathStyle,
    limits: MathLimits,
) -> Result<ParsedFormula, MathError> {
    // pulldown-latex 会刻意拒绝对齐环境之外的 `\\`。Markdown 数学块常用它，
    // 所以只把含环境外换行的公式包进单列 gathered 环境；已有 matrix/align
    // 行保留自身作用域，不会被二次包裹。
    let wrapped = display && has_unscoped_line_break(source);
    // 注释必须由注入换行终止，否则末尾 `%` 会吞掉注入的 `\end{gathered}`。
    let parser_source = if wrapped {
        Cow::Owned(format!("\\begin{{gathered}}{}\n\\end{{gathered}}", source))
    } else {
        Cow::Borrowed(source)
    };
    let storage = Storage::new();
    let mut builder = Builder::new(style, limits, wrapped);
    let mut event_count = 0usize;
    for event in Parser::new(parser_source.as_ref(), &storage) {
        if event_count >= limits.max_events {
            return Err(MathError::new(MathErrorKind::EventLimit, source.len()));
        }
        event_count += 1;
        let event = event.map_err(|_| MathError::new(MathErrorKind::Parse, 0))?;
        builder.consume(event)?;
    }
    let (arena, root) = builder.finish()?;
    Ok(ParsedFormula {
        arena,
        root,
        style,
        event_count,
    })
}

/// 重写 `pulldown-latex` 未实现的纯呈现命令。
///
/// 未知原语会中断整条解析，于是推理模型用来框最终答案的一个 `\boxed{…}`
/// 就能让整条公式以原始 TeX 留在屏幕上。这些重写保留数学内容、只丢装饰：
///
/// * `\boxed{X}` -> `X`。真正的边框需要我们没有的布局节点；无框公式好过
///   渲染不出来的公式。
/// * `\tag{n}` -> `\quad(n)`，`\tag*{n}` -> `\quad n`。编号留在公式旁边，
///   而不是推到页边（那需要公式级编号）。
/// * `\label{name}` 消失，未解析的 `\ref{name}` / `\eqref{name}` 仍可读为
///   `name` 与 `(name)`。跨公式解析标签需要文档级状态；保留可用公式
///   胜过拒绝整个表达式。
/// * `\leftroot` / `\uproot`（amsmath 的根指数装饰偏移）及其数字参数消失，
///   根号本身仍可渲染。
///
/// 其余命令原样传递，因此不支持的宏仍会让解析失败、保留源码原文。
fn substitute_unsupported_presentation(
    source: &str,
    remaining_depth: usize,
) -> Result<Cow<'_, str>, MathError> {
    if ![
        r"\boxed",
        r"\tag",
        r"\label",
        r"\ref",
        r"\eqref",
        r"\leftroot",
        r"\uproot",
    ]
    .iter()
    .any(|command| source.contains(command))
    {
        return Ok(Cow::Borrowed(source));
    }

    let mut output = String::with_capacity(source.len());
    let mut cursor = 0usize;
    while cursor < source.len() {
        let Some(relative) = source[cursor..].find(['\\', '%']) else {
            break;
        };
        let special = cursor + relative;
        if source.as_bytes()[special] == b'%' {
            let end = super::validate::skip_comment(source, special);
            output.push_str(&source[cursor..end]);
            cursor = end;
            continue;
        }
        let command = special;
        let name_start = command + 1;
        let name_end = name_start
            + source[name_start..]
                .find(|character: char| !character.is_ascii_alphabetic())
                .unwrap_or(source.len() - name_start);
        let name = &source[name_start..name_end];
        if matches!(name, "leftroot" | "uproot") {
            output.push_str(&source[cursor..command]);
            cursor = root_adjustment_end(source, name_end);
            continue;
        }

        let starred = name == "tag" && source[name_end..].starts_with('*');
        let argument_at = name_end + usize::from(starred);
        let (prefix, suffix, keep_argument) = match name {
            "boxed" => ("", "", true),
            "tag" if starred => (r"\quad ", "", true),
            "tag" => (r"\quad(", ")", true),
            "label" => ("", "", false),
            "ref" => (r"\text{", "}", true),
            "eqref" => (r"\text{(", ")}", true),
            // 其余命令原样通过。空命令名是转义字符，必须在这里消费它后面的
            // 一个完整字符，否则 `\\` 或 `\%` 会被重新扫描成命令/注释开头。
            _ => {
                let end = if name_end == name_start {
                    source[name_start..]
                        .char_indices()
                        .nth(1)
                        .map_or(source.len(), |(index, _)| name_start + index)
                } else {
                    name_end
                };
                output.push_str(&source[cursor..end]);
                cursor = end;
                continue;
            }
        };
        let Some(argument) = brace_group(source, argument_at) else {
            output.push_str(&source[cursor..argument_at]);
            cursor = argument_at;
            continue;
        };
        output.push_str(&source[cursor..command]);
        output.push_str(prefix);
        if keep_argument {
            if remaining_depth == 0 {
                return Err(MathError::new(MathErrorKind::Parse, command));
            }
            let nested = substitute_unsupported_presentation(
                &source[argument.clone()],
                remaining_depth - 1,
            )?;
            output.push_str(&nested);
        }
        output.push_str(suffix);
        cursor = argument.end + 1;
    }
    output.push_str(&source[cursor..]);
    Ok(Cow::Owned(output))
}

/// 消费 amsmath 根指数定位命令接受的可选有符号整数。非数字内容原样保留，
/// 兼容重写不得静默丢弃任意公式源码。
fn root_adjustment_end(source: &str, command_end: usize) -> usize {
    let Some(relative) = source[command_end..].find(|character: char| !character.is_whitespace())
    else {
        return command_end;
    };
    let argument_start = command_end + relative;

    if source[argument_start..].starts_with('{') {
        if let Some(argument) = brace_group(source, argument_start) {
            let value = source[argument.clone()].trim();
            if !value.is_empty()
                && value
                    .strip_prefix(['+', '-'])
                    .unwrap_or(value)
                    .chars()
                    .all(|character| character.is_ascii_digit())
            {
                return argument.end + 1;
            }
        }
        return command_end;
    }

    let bytes = source.as_bytes();
    let mut end = argument_start;
    if matches!(bytes.get(end), Some(b'+') | Some(b'-')) {
        end += 1;
    }
    let digits_start = end;
    while bytes.get(end).is_some_and(u8::is_ascii_digit) {
        end += 1;
    }
    if end > digits_start { end } else { command_end }
}

/// `at` 处（只跳过空白）`{…}` 组内容的字节范围。
///
/// 与校验器共用同一词法：被转义的花括号不开启/闭合组，`%` 注释内的
/// 花括号与转义序列同样不参与分组计数。
fn brace_group(source: &str, at: usize) -> Option<std::ops::Range<usize>> {
    let offset = source[at..].find(|character: char| !character.is_whitespace())?;
    let open = at + offset;
    if !source[open..].starts_with('{') {
        return None;
    }

    let mut depth = 0usize;
    let mut escaped = false;
    let mut index = open;
    while index < source.len() {
        let character = source[index..].chars().next()?;
        if escaped {
            escaped = false;
            index += character.len_utf8();
            continue;
        }
        match character {
            '\\' => {
                escaped = true;
                index += 1;
            }
            '%' => {
                index = super::validate::skip_comment(source, index);
            }
            '{' => {
                depth += 1;
                index += 1;
            }
            '}' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(open + 1..index);
                }
                index += 1;
            }
            _ => index += character.len_utf8(),
        }
    }
    None
}

/// 一次线性扫描检测 `\begin{...}` 环境之外的 `\\`。注释直接跳过，
/// 因为其中的换行命令不生效。
fn has_unscoped_line_break(source: &str) -> bool {
    let bytes = source.as_bytes();
    let mut environment_depth = 0usize;
    let mut offset = 0usize;
    while offset < bytes.len() {
        match bytes[offset] {
            b'%' => {
                offset = super::validate::skip_comment(source, offset);
            }
            b'\\' if bytes.get(offset + 1) == Some(&b'\\') => {
                if environment_depth == 0 {
                    return true;
                }
                offset += 2;
            }
            b'\\' => {
                offset += 1;
                let command_start = offset;
                while offset < bytes.len()
                    && (bytes[offset].is_ascii_alphabetic() || bytes[offset] == b'@')
                {
                    offset += 1;
                }
                let command = &source[command_start..offset];
                if matches!(command, "begin" | "end") {
                    while offset < bytes.len() && bytes[offset].is_ascii_whitespace() {
                        offset += 1;
                    }
                    if bytes.get(offset) == Some(&b'{')
                        && let Some(end) = bytes[offset + 1..].iter().position(|byte| *byte == b'}')
                    {
                        offset += end + 2;
                        if command == "begin" {
                            environment_depth = environment_depth.saturating_add(1);
                        } else {
                            environment_depth = environment_depth.saturating_sub(1);
                        }
                    }
                } else if command.is_empty() {
                    offset += source[offset..]
                        .chars()
                        .next()
                        .map(char::len_utf8)
                        .unwrap_or(0);
                }
            }
            byte if byte.is_ascii() => offset += 1,
            _ => {
                offset += source[offset..]
                    .chars()
                    .next()
                    .map(char::len_utf8)
                    .unwrap_or(1)
            }
        }
    }
    false
}

#[derive(Clone, Copy, Debug)]
struct ParseState {
    variant: FontVariant,
    style_override: Option<StyleOverride>,
}

enum Context {
    Container(Container),
    Pending(Pending),
}

struct Container {
    kind: ContainerKind,
    state: ParseState,
    structural_style_override: Option<StyleOverride>,
    elements: Vec<NodeId>,
    counts_toward_depth: bool,
}

enum ContainerKind {
    Root,
    Group,
    LeftRight {
        open: Option<char>,
        close: Option<char>,
    },
    Matrix(MatrixBuild),
}

struct MatrixBuild {
    alignments: Vec<ColumnAlign>,
    cells: Vec<NodeId>,
    row_lengths: Vec<u16>,
    current_row_start: usize,
    fence: Option<(Option<char>, Option<char>)>,
}

struct Pending {
    kind: PendingKind,
    children: Vec<NodeId>,
    expected: usize,
}

enum PendingKind {
    Fraction {
        bar: bool,
        style_override: Option<StyleOverride>,
    },
    SquareRoot {
        style_override: Option<StyleOverride>,
    },
    Root {
        style_override: Option<StyleOverride>,
    },
    Scripts {
        ty: ScriptType,
        placement: ScriptPlacement,
        style_override: Option<StyleOverride>,
    },
    Negation {
        style_override: Option<StyleOverride>,
    },
}

struct Builder {
    arena: MathArena,
    contexts: Vec<Context>,
    limits: MathLimits,
    matrix_cell_count: usize,
    next_style_scope: u16,
    syntactic_depth: usize,
    skip_next_container_depth: bool,
}

impl Builder {
    fn new(_style: MathStyle, limits: MathLimits, implicit_wrapper: bool) -> Self {
        let root = Container {
            kind: ContainerKind::Root,
            state: ParseState {
                variant: FontVariant::Normal,
                style_override: None,
            },
            structural_style_override: None,
            elements: Vec::new(),
            counts_toward_depth: false,
        };
        Self {
            arena: MathArena::default(),
            contexts: vec![Context::Container(root)],
            limits,
            matrix_cell_count: 0,
            next_style_scope: 0,
            syntactic_depth: 0,
            skip_next_container_depth: implicit_wrapper,
        }
    }

    fn consume(&mut self, event: Event<'_>) -> Result<(), MathError> {
        match event {
            Event::Content(content) => {
                let state = self.current_state()?;
                let node = self.content_node(content, state)?;
                self.deliver(node)
            }
            Event::Begin(grouping) => self.begin(grouping),
            Event::End => self.end(),
            Event::Visual(visual) => self.pending_visual(visual),
            Event::Script { ty, position } => {
                let style_override = self.current_state()?.style_override;
                let expected = match ty {
                    ScriptType::Subscript | ScriptType::Superscript => 2,
                    ScriptType::SubSuperscript => 3,
                };
                self.push_context(Context::Pending(Pending {
                    kind: PendingKind::Scripts {
                        ty,
                        placement: script_placement(position),
                        style_override,
                    },
                    children: Vec::with_capacity(expected),
                    expected,
                }))
            }
            Event::Space { width, height } => {
                let style_override = self.current_state()?.style_override;
                let node = self.add_node(MathNode::Space {
                    width,
                    height,
                    style_override,
                })?;
                self.deliver(node)
            }
            Event::StateChange(change) => self.state_change(change),
            Event::EnvironmentFlow(flow) => self.environment_flow(flow),
        }
    }

    fn current_state(&self) -> Result<ParseState, MathError> {
        self.contexts
            .iter()
            .rev()
            .find_map(|context| match context {
                Context::Container(container) => Some(container.state),
                Context::Pending(_) => None,
            })
            .ok_or_else(|| MathError::new(MathErrorKind::Parse, 0))
    }

    fn push_context(&mut self, context: Context) -> Result<(), MathError> {
        // 深度只计语法容器（分组/环境/\left\right），与 validate 同一口径；
        // Root 与隐式 gathered 包装不占预算。Pending 由事件/节点预算兜底。
        if self.contexts.len() > self.limits.max_events.saturating_add(2) {
            return Err(MathError::new(MathErrorKind::EventLimit, 0));
        }
        if let Context::Container(container) = &context
            && container.counts_toward_depth
        {
            if self.syntactic_depth >= self.limits.max_depth {
                return Err(MathError::new(MathErrorKind::NestingTooDeep, 0));
            }
            self.syntactic_depth += 1;
        }
        self.contexts.push(context);
        Ok(())
    }

    fn begin(&mut self, grouping: Grouping) -> Result<(), MathError> {
        let state = self.current_state()?;
        let kind = match grouping {
            Grouping::Normal => ContainerKind::Group,
            Grouping::LeftRight(open, close) => ContainerKind::LeftRight { open, close },
            grouping => {
                let (alignments, fence) = matrix_shape(&grouping);
                ContainerKind::Matrix(MatrixBuild {
                    alignments,
                    cells: Vec::new(),
                    row_lengths: Vec::new(),
                    current_row_start: 0,
                    fence,
                })
            }
        };
        let counts_toward_depth = !std::mem::take(&mut self.skip_next_container_depth);
        self.push_context(Context::Container(Container {
            kind,
            state,
            structural_style_override: state.style_override,
            elements: Vec::new(),
            counts_toward_depth,
        }))
    }

    fn end(&mut self) -> Result<(), MathError> {
        if self.contexts.len() <= 1 {
            return Err(MathError::new(MathErrorKind::Parse, 0));
        }
        let Some(Context::Container(container)) = self.contexts.pop() else {
            return Err(MathError::new(MathErrorKind::Parse, 0));
        };
        if container.counts_toward_depth {
            self.syntactic_depth = self.syntactic_depth.saturating_sub(1);
        }
        let node = self.finish_container(container)?;
        self.deliver(node)
    }

    fn pending_visual(&mut self, visual: Visual) -> Result<(), MathError> {
        let style_override = self.current_state()?.style_override;
        let (kind, expected) = match visual {
            Visual::Fraction(thickness) => (
                PendingKind::Fraction {
                    bar: !matches!(thickness, Some(value) if value.value == 0.0),
                    style_override,
                },
                2,
            ),
            Visual::SquareRoot => (PendingKind::SquareRoot { style_override }, 1),
            Visual::Root => (PendingKind::Root { style_override }, 2),
            Visual::Negation => (PendingKind::Negation { style_override }, 1),
        };
        self.push_context(Context::Pending(Pending {
            kind,
            children: Vec::with_capacity(expected),
            expected,
        }))
    }

    fn state_change(&mut self, change: StateChange) -> Result<(), MathError> {
        let Some(container) = self
            .contexts
            .iter_mut()
            .rev()
            .find_map(|context| match context {
                Context::Container(container) => Some(container),
                Context::Pending(_) => None,
            })
        else {
            return Err(MathError::new(MathErrorKind::Parse, 0));
        };

        match change {
            StateChange::Font(font) => {
                container.state.variant = font.map(font_variant).unwrap_or(FontVariant::Normal)
            }
            StateChange::Style(style) => {
                let scope = self.next_style_scope;
                self.next_style_scope = self
                    .next_style_scope
                    .checked_add(1)
                    .ok_or_else(|| MathError::new(MathErrorKind::EventLimit, 0))?;
                container.state.style_override = Some(StyleOverride {
                    style: math_style(style),
                    scope,
                });
            }
            StateChange::Color(_) => {}
        }
        Ok(())
    }

    fn environment_flow(&mut self, flow: EnvironmentFlow) -> Result<(), MathError> {
        let Some(Context::Container(container)) = self.contexts.last() else {
            return Err(MathError::new(MathErrorKind::Parse, 0));
        };
        if !matches!(container.kind, ContainerKind::Matrix(_)) {
            return Err(MathError::new(MathErrorKind::Parse, 0));
        }

        match flow {
            EnvironmentFlow::Alignment => self.finish_matrix_cell(),
            EnvironmentFlow::NewLine { .. } => {
                self.finish_matrix_cell()?;
                self.finish_matrix_row()
            }
            EnvironmentFlow::StartLines { .. } => Ok(()),
        }
    }

    fn finish_matrix_cell(&mut self) -> Result<(), MathError> {
        if self.matrix_cell_count >= self.limits.max_matrix_cells {
            return Err(MathError::new(MathErrorKind::MatrixCellLimit, 0));
        }
        let elements = match self.contexts.last_mut() {
            Some(Context::Container(container))
                if matches!(container.kind, ContainerKind::Matrix(_)) =>
            {
                mem::take(&mut container.elements)
            }
            _ => return Err(MathError::new(MathErrorKind::Parse, 0)),
        };
        let cell = self.add_row(elements)?;
        let Some(Context::Container(Container {
            kind: ContainerKind::Matrix(matrix),
            ..
        })) = self.contexts.last_mut()
        else {
            return Err(MathError::new(MathErrorKind::Parse, 0));
        };
        matrix.cells.push(cell);
        self.matrix_cell_count += 1;
        Ok(())
    }

    fn finish_matrix_row(&mut self) -> Result<(), MathError> {
        let Some(Context::Container(Container {
            kind: ContainerKind::Matrix(matrix),
            ..
        })) = self.contexts.last_mut()
        else {
            return Err(MathError::new(MathErrorKind::Parse, 0));
        };
        let len = matrix.cells.len().saturating_sub(matrix.current_row_start);
        if len > self.limits.max_children || len > u16::MAX as usize {
            return Err(MathError::new(MathErrorKind::ChildLimit, 0));
        }
        matrix.row_lengths.push(len as u16);
        matrix.current_row_start = matrix.cells.len();
        Ok(())
    }

    fn deliver(&mut self, mut node: NodeId) -> Result<(), MathError> {
        loop {
            match self.contexts.last_mut() {
                Some(Context::Container(container)) => {
                    if container.elements.len() >= self.limits.max_children {
                        return Err(MathError::new(MathErrorKind::ChildLimit, 0));
                    }
                    container.elements.push(node);
                    return Ok(());
                }
                Some(Context::Pending(pending)) => {
                    pending.children.push(node);
                    if pending.children.len() < pending.expected {
                        return Ok(());
                    }
                }
                None => return Err(MathError::new(MathErrorKind::Parse, 0)),
            }

            let Some(Context::Pending(pending)) = self.contexts.pop() else {
                return Err(MathError::new(MathErrorKind::Parse, 0));
            };
            node = self.finish_pending(pending)?;
        }
    }

    fn finish_pending(&mut self, pending: Pending) -> Result<NodeId, MathError> {
        let children = pending.children;
        let node = match pending.kind {
            PendingKind::Fraction {
                bar,
                style_override,
            } => MathNode::Fraction {
                numerator: children[0],
                denominator: children[1],
                bar,
                style_override,
            },
            PendingKind::SquareRoot { style_override } => MathNode::Radical {
                degree: None,
                body: children[0],
                style_override,
            },
            PendingKind::Root { style_override } => MathNode::Radical {
                degree: Some(children[1]),
                body: children[0],
                style_override,
            },
            PendingKind::Negation { style_override } => MathNode::Negation {
                body: children[0],
                style_override,
            },
            PendingKind::Scripts {
                ty,
                placement,
                style_override,
            } => {
                if matches!(ty, ScriptType::Superscript)
                    && matches!(placement, ScriptPlacement::AboveBelow)
                    && let Some(accent) = self.single_character(children[1])
                {
                    MathNode::Accent {
                        accent,
                        body: children[0],
                        style_override,
                    }
                } else {
                    let (subscript, superscript) = match ty {
                        ScriptType::Subscript => (Some(children[1]), None),
                        ScriptType::Superscript => (None, Some(children[1])),
                        ScriptType::SubSuperscript => (Some(children[1]), Some(children[2])),
                    };
                    MathNode::Scripts {
                        base: children[0],
                        subscript,
                        superscript,
                        placement,
                        style_override,
                    }
                }
            }
        };
        self.add_node(node)
    }

    fn single_character(&self, node: NodeId) -> Option<char> {
        match self.arena.node(node) {
            MathNode::Glyph { character, .. } | MathNode::Operator { character, .. } => {
                Some(*character)
            }
            MathNode::Row(range) => {
                let [child] = self.arena.children(*range) else {
                    return None;
                };
                self.single_character(*child)
            }
            _ => None,
        }
    }

    fn finish_container(&mut self, mut container: Container) -> Result<NodeId, MathError> {
        match container.kind {
            ContainerKind::Root => Err(MathError::new(MathErrorKind::Parse, 0)),
            ContainerKind::Group => self.add_row(container.elements),
            ContainerKind::LeftRight { open, close } => {
                let style_override = container.structural_style_override;
                let body = self.add_row(container.elements)?;
                self.add_node(MathNode::Fenced {
                    open,
                    close,
                    body,
                    style_override,
                })
            }
            ContainerKind::Matrix(mut matrix) => {
                let row_is_open = !container.elements.is_empty()
                    || matrix.cells.len() > matrix.current_row_start
                    || matrix.row_lengths.is_empty();
                if row_is_open {
                    if self.matrix_cell_count >= self.limits.max_matrix_cells {
                        return Err(MathError::new(MathErrorKind::MatrixCellLimit, 0));
                    }
                    let cell = self.add_row(mem::take(&mut container.elements))?;
                    matrix.cells.push(cell);
                    self.matrix_cell_count += 1;
                    let len = matrix.cells.len().saturating_sub(matrix.current_row_start);
                    if len > self.limits.max_children || len > u16::MAX as usize {
                        return Err(MathError::new(MathErrorKind::ChildLimit, 0));
                    }
                    matrix.row_lengths.push(len as u16);
                }
                self.add_matrix(matrix, container.structural_style_override)
            }
        }
    }

    fn add_matrix(
        &mut self,
        matrix: MatrixBuild,
        style_override: Option<StyleOverride>,
    ) -> Result<NodeId, MathError> {
        let row_start = self.arena.matrix_rows.len();
        let mut cell_start = 0usize;
        for length in &matrix.row_lengths {
            let end = cell_start + *length as usize;
            let cells = self.add_children(&matrix.cells[cell_start..end])?;
            self.arena.matrix_rows.push(MatrixRow { cells });
            cell_start = end;
        }
        if row_start > u32::MAX as usize || matrix.row_lengths.len() > u16::MAX as usize {
            return Err(MathError::new(MathErrorKind::NodeLimit, 0));
        }
        let rows = RowRange {
            start: row_start as u32,
            len: matrix.row_lengths.len() as u16,
        };

        if matrix.alignments.len() > self.limits.max_children
            || matrix.alignments.len() > u16::MAX as usize
            || self.arena.alignments.len() > u32::MAX as usize
        {
            return Err(MathError::new(MathErrorKind::ChildLimit, 0));
        }
        let alignments = AlignRange {
            start: self.arena.alignments.len() as u32,
            len: matrix.alignments.len() as u16,
        };
        self.arena.alignments.extend(matrix.alignments);
        let node = self.add_node(MathNode::Matrix {
            rows,
            alignments,
            style_override,
        })?;
        if let Some((open, close)) = matrix.fence {
            self.add_node(MathNode::Fenced {
                open,
                close,
                body: node,
                style_override,
            })
        } else {
            Ok(node)
        }
    }

    fn content_node(
        &mut self,
        content: Content<'_>,
        state: ParseState,
    ) -> Result<NodeId, MathError> {
        match content {
            Content::Text(text) => self.characters_node(
                text.chars().map(|character| {
                    if matches!(character, '\r' | '\n') {
                        ' '
                    } else {
                        character
                    }
                }),
                AtomClass::Ord,
                ParseState {
                    variant: FontVariant::UpRight,
                    ..state
                },
            ),
            Content::Number(number) => self.characters_node(number.chars(), AtomClass::Ord, state),
            Content::Function(name) => {
                let body = self.characters_node(
                    name.chars(),
                    AtomClass::Ord,
                    ParseState {
                        variant: FontVariant::UpRight,
                        ..state
                    },
                )?;
                self.add_node(MathNode::OperatorName {
                    body,
                    limits: is_limit_operator(name),
                    style_override: state.style_override,
                })
            }
            Content::Ordinary { content, stretchy } => {
                self.add_glyph(content, AtomClass::Ord, state, stretchy, None)
            }
            Content::LargeOp { content, small } => self.add_node(MathNode::Operator {
                character: content,
                variant: state.variant,
                style_override: state.style_override,
                small,
            }),
            Content::BinaryOp { content, .. } => {
                self.add_glyph(content, AtomClass::Bin, state, false, None)
            }
            Content::Relation { content, .. } => {
                let mut buffer = [0u8; 8];
                let encoded = content.encode_utf8_to_buf(&mut buffer);
                let text = std::str::from_utf8(encoded)
                    .map_err(|_| MathError::new(MathErrorKind::Parse, 0))?;
                self.characters_node(text.chars(), AtomClass::Rel, state)
            }
            Content::Delimiter { content, size, ty } => {
                let class = match ty {
                    DelimiterType::Open => AtomClass::Open,
                    DelimiterType::Close => AtomClass::Close,
                    DelimiterType::Fence => AtomClass::Inner,
                };
                self.add_glyph(content, class, state, false, size.map(delimiter_scale))
            }
            Content::Punctuation(character) => {
                self.add_glyph(character, AtomClass::Punct, state, false, None)
            }
        }
    }

    fn characters_node(
        &mut self,
        characters: impl Iterator<Item = char>,
        class: AtomClass,
        state: ParseState,
    ) -> Result<NodeId, MathError> {
        let mut nodes = Vec::new();
        for character in characters {
            if nodes.len() >= self.limits.max_children {
                return Err(MathError::new(MathErrorKind::ChildLimit, 0));
            }
            nodes.push(self.add_glyph(character, class, state, false, None)?);
        }
        if let [node] = nodes.as_slice() {
            Ok(*node)
        } else {
            self.add_row(nodes)
        }
    }

    fn add_glyph(
        &mut self,
        character: char,
        class: AtomClass,
        state: ParseState,
        stretchy: bool,
        delimiter_scale: Option<DelimiterScale>,
    ) -> Result<NodeId, MathError> {
        self.add_node(MathNode::Glyph {
            character,
            class,
            variant: state.variant,
            style_override: state.style_override,
            stretchy,
            delimiter_scale,
        })
    }

    fn add_row(&mut self, elements: Vec<NodeId>) -> Result<NodeId, MathError> {
        let children = self.add_children(&elements)?;
        self.add_node(MathNode::Row(children))
    }

    fn add_children(&mut self, elements: &[NodeId]) -> Result<ChildRange, MathError> {
        if elements.len() > self.limits.max_children || elements.len() > u16::MAX as usize {
            return Err(MathError::new(MathErrorKind::ChildLimit, 0));
        }
        if self.arena.children.len() > u32::MAX as usize {
            return Err(MathError::new(MathErrorKind::NodeLimit, 0));
        }
        let range = ChildRange {
            start: self.arena.children.len() as u32,
            len: elements.len() as u16,
        };
        self.arena.children.extend_from_slice(elements);
        Ok(range)
    }

    fn add_node(&mut self, node: MathNode) -> Result<NodeId, MathError> {
        if self.arena.nodes.len() >= self.limits.max_nodes
            || self.arena.nodes.len() >= u16::MAX as usize
        {
            return Err(MathError::new(MathErrorKind::NodeLimit, 0));
        }
        let id = NodeId(self.arena.nodes.len() as u16);
        self.arena.nodes.push(node);
        Ok(id)
    }

    fn finish(mut self) -> Result<(MathArena, NodeId), MathError> {
        if self.contexts.len() != 1 {
            return Err(MathError::new(MathErrorKind::Parse, 0));
        }
        let Some(Context::Container(root)) = self.contexts.pop() else {
            return Err(MathError::new(MathErrorKind::Parse, 0));
        };
        let root = self.add_row(root.elements)?;
        Ok((self.arena, root))
    }
}

fn font_variant(font: Font) -> FontVariant {
    match font {
        Font::BoldScript => FontVariant::BoldScript,
        Font::BoldItalic => FontVariant::BoldItalic,
        Font::Bold => FontVariant::Bold,
        Font::Fraktur => FontVariant::Fraktur,
        Font::Script => FontVariant::Script,
        Font::Monospace => FontVariant::Monospace,
        Font::SansSerif => FontVariant::SansSerif,
        Font::DoubleStruck => FontVariant::DoubleStruck,
        Font::Italic => FontVariant::Italic,
        Font::BoldFraktur => FontVariant::BoldFraktur,
        Font::SansSerifBoldItalic => FontVariant::SansSerifBoldItalic,
        Font::SansSerifItalic => FontVariant::SansSerifItalic,
        Font::BoldSansSerif => FontVariant::BoldSansSerif,
        Font::UpRight => FontVariant::UpRight,
    }
}

fn math_style(style: Style) -> MathStyle {
    match style {
        Style::Display => MathStyle::Display,
        Style::Text => MathStyle::Text,
        Style::Script => MathStyle::Script,
        Style::ScriptScript => MathStyle::ScriptScript,
    }
}

fn script_placement(position: ScriptPosition) -> ScriptPlacement {
    match position {
        ScriptPosition::Right => ScriptPlacement::Right,
        ScriptPosition::AboveBelow => ScriptPlacement::AboveBelow,
        ScriptPosition::Movable => ScriptPlacement::Movable,
    }
}

fn delimiter_scale(size: DelimiterSize) -> DelimiterScale {
    match size {
        DelimiterSize::Big => DelimiterScale::Big,
        DelimiterSize::BIG => DelimiterScale::BigUpper,
        DelimiterSize::Bigg => DelimiterScale::Bigg,
        DelimiterSize::BIGG => DelimiterScale::BiggUpper,
    }
}

fn column_align(alignment: ColumnAlignment) -> ColumnAlign {
    match alignment {
        ColumnAlignment::Left => ColumnAlign::Left,
        ColumnAlignment::Center => ColumnAlign::Center,
        ColumnAlignment::Right => ColumnAlign::Right,
    }
}

/// 矩阵环境可选的隐式左右围栏。
type MatrixFence = Option<(Option<char>, Option<char>)>;

fn matrix_shape(grouping: &Grouping) -> (Vec<ColumnAlign>, MatrixFence) {
    match grouping {
        Grouping::Array(columns) => (
            columns
                .iter()
                .filter_map(|column| match column {
                    ArrayColumn::Column(alignment) => Some(column_align(*alignment)),
                    ArrayColumn::Separator(_) => None,
                })
                .collect(),
            None,
        ),
        Grouping::Matrix { alignment } | Grouping::SubArray { alignment } => {
            (vec![column_align(*alignment)], None)
        }
        Grouping::Cases { left } => (
            vec![ColumnAlign::Left, ColumnAlign::Left],
            Some(if *left {
                (Some('{'), None)
            } else {
                (None, Some('}'))
            }),
        ),
        Grouping::Align { .. }
        | Grouping::Aligned
        | Grouping::Split
        | Grouping::Alignat { .. }
        | Grouping::Alignedat { .. } => (vec![ColumnAlign::Right, ColumnAlign::Left], None),
        Grouping::Equation { .. }
        | Grouping::Gather { .. }
        | Grouping::Gathered
        | Grouping::Multline => (vec![ColumnAlign::Center], None),
        Grouping::Normal | Grouping::LeftRight(_, _) => unreachable!(),
    }
}

fn is_limit_operator(name: &str) -> bool {
    matches!(
        name,
        "lim" | "liminf" | "limsup" | "max" | "min" | "sup" | "inf" | "det" | "gcd" | "Pr"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::ir::{AtomClass, FontVariant, MathNode, NodeId, ScriptPlacement};
    use crate::math::{DEFAULT_LIMITS, MathErrorKind};

    fn parse(source: &str) -> ParsedFormula {
        parse_formula_source(source, false, DEFAULT_LIMITS).unwrap()
    }

    fn substitute(source: &str) -> Cow<'_, str> {
        substitute_unsupported_presentation(source, DEFAULT_LIMITS.max_depth).unwrap()
    }

    fn root_children(formula: &ParsedFormula) -> &[NodeId] {
        let MathNode::Row(range) = formula.arena.node(formula.root) else {
            panic!()
        };
        formula.arena.children(*range)
    }

    #[test]
    fn presentation_only_commands_do_not_abort_the_parse() {
        // pulldown-latex 0.7.1 没有 `\boxed` / `\tag` 原语，未知原语会中断整条
        // 公式——一个 `\boxed` 曾让整条回答以原始 TeX 留在屏幕上。
        assert_eq!(substitute(r"\boxed{E=mc^2}").as_ref(), "E=mc^2");
        assert_eq!(substitute(r"x=1 \tag{3}").as_ref(), r"x=1 \quad(3)");
        assert_eq!(substitute(r"x=1 \tag*{A}").as_ref(), r"x=1 \quad A");
        assert_eq!(
            substitute(r"\boxed{\boxed{\frac{1}{2}}}").as_ref(),
            r"\frac{1}{2}",
            "嵌套装饰会完全展开"
        );
        // 未命中的源码保持借用，且无关命令前的 `\\` 行断不得被重新扫描成命令。
        assert!(matches!(
            substitute(r"\frac{1}{2} \\ \sqrt{x}"),
            Cow::Borrowed(_)
        ));
        assert_eq!(
            substitute(r"\\\boxed{x} \tagged{y}").as_ref(),
            r"\\x \tagged{y}"
        );

        let numbered = concat!(
            r"\boxed{\nabla\cdot\mathbf{E}=\frac{\rho}{\varepsilon_0}}",
            "\n",
            r"\tag{1}"
        );
        assert!(parse_formula_source(numbered, true, DEFAULT_LIMITS).is_ok());
    }

    #[test]
    fn cross_references_and_root_offsets_degrade_without_losing_the_formula() {
        assert_eq!(
            substitute(r"y=Hx.\label{eq:conv} \quad \eqref{eq:conv}=\ref{eq:conv}").as_ref(),
            r"y=Hx. \quad \text{(eq:conv)}=\text{eq:conv}"
        );
        assert_eq!(
            substitute(r"\sqrt[\leftroot-2\uproot{2} n]{x} + \leftroot{x}").as_ref(),
            r"\sqrt[ n]{x} + {x}",
            "只消费数字型根指数偏移"
        );

        for source in [
            r"y=Hx.\label{eq:conv} \tag{5}",
            r"\eqref{eq:conv}=\ref{eq:conv}",
            r"\sqrt[\leftroot-2\uproot2 n]{x}",
        ] {
            assert!(
                parse_formula_source(source, true, DEFAULT_LIMITS).is_ok(),
                "兼容源码应可渲染：{source:?}"
            );
        }
    }

    #[test]
    fn parses_atoms_fraction_radical_and_scripts_into_arena() {
        let formula = parse(r"x_i^2+\frac{1}{\sqrt{y}}");
        assert!(formula.arena.nodes.len() <= DEFAULT_LIMITS.max_nodes);
        let children = root_children(&formula);
        assert_eq!(children.len(), 3);
        let MathNode::Scripts {
            placement,
            subscript,
            superscript,
            ..
        } = formula.arena.node(children[0])
        else {
            panic!("expected scripts")
        };
        assert_eq!(*placement, ScriptPlacement::Right);
        assert!(subscript.is_some() && superscript.is_some());
        assert!(matches!(
            formula.arena.node(children[2]),
            MathNode::Fraction { .. }
        ));
    }

    #[test]
    fn relation_and_font_state_keep_semantic_atom_data() {
        let formula = parse(r"\mathbb{R} \le x");
        let children = root_children(&formula);
        let MathNode::Row(styled) = formula.arena.node(children[0]) else {
            panic!()
        };
        let MathNode::Glyph {
            character: 'R',
            variant,
            ..
        } = formula.arena.node(formula.arena.children(*styled)[0])
        else {
            panic!()
        };
        assert_eq!(*variant, FontVariant::DoubleStruck);
        assert!(children.iter().any(|id| matches!(
            formula.arena.node(*id),
            MathNode::Glyph {
                class: AtomClass::Rel,
                ..
            }
        )));
    }

    #[test]
    fn left_right_and_matrix_preserve_structure() {
        let formula = parse(r"\left(\begin{matrix}a&b\\c&d\end{matrix}\right)");
        let [fenced] = root_children(&formula) else {
            panic!()
        };
        let MathNode::Fenced {
            open: Some('('),
            close: Some(')'),
            body,
            ..
        } = formula.arena.node(*fenced)
        else {
            panic!("expected fenced matrix")
        };
        let MathNode::Row(body_children) = formula.arena.node(*body) else {
            panic!()
        };
        let [matrix] = formula.arena.children(*body_children) else {
            panic!()
        };
        let MathNode::Matrix { rows, .. } = formula.arena.node(*matrix) else {
            panic!()
        };
        let rows = formula.arena.rows(*rows);
        assert_eq!(rows.len(), 2);
        assert!(
            rows.iter()
                .all(|row| formula.arena.children(row.cells).len() == 2)
        );
    }

    #[test]
    fn cases_adds_only_the_implicit_left_brace() {
        let formula = parse(r"\begin{cases}x&x>0\\-x&x\le0\end{cases}");
        let [fenced] = root_children(&formula) else {
            panic!()
        };
        let MathNode::Fenced {
            open: Some('{'),
            close: None,
            body,
            ..
        } = formula.arena.node(*fenced)
        else {
            panic!("expected implicit cases brace")
        };
        let MathNode::Matrix {
            rows, alignments, ..
        } = formula.arena.node(*body)
        else {
            panic!()
        };
        assert_eq!(formula.arena.rows(*rows).len(), 2);
        assert_eq!(
            formula.arena.row_alignments(*alignments),
            &[
                crate::math::ir::ColumnAlign::Left,
                crate::math::ir::ColumnAlign::Left
            ]
        );
        assert!(formula.event_count > 0);
        assert_eq!(formula.style, crate::math::ir::MathStyle::Text);
    }

    #[test]
    fn accents_and_display_movable_limits_stay_distinct() {
        let accent = parse(r"\hat{x}");
        assert!(matches!(
            accent.arena.node(root_children(&accent)[0]),
            MathNode::Accent { .. }
        ));

        let display = parse_formula_source(r"\sum_{i=0}^{n}", true, DEFAULT_LIMITS).unwrap();
        let MathNode::Scripts { placement, .. } = display.arena.node(root_children(&display)[0])
        else {
            panic!()
        };
        assert_eq!(*placement, ScriptPlacement::Movable);
    }

    #[test]
    fn parser_enforces_event_node_and_matrix_budgets() {
        let mut event_limits = DEFAULT_LIMITS;
        event_limits.max_events = 2;
        assert_eq!(
            parse_formula_source("abc", false, event_limits)
                .unwrap_err()
                .kind,
            MathErrorKind::EventLimit
        );

        let mut node_limits = DEFAULT_LIMITS;
        node_limits.max_nodes = 2;
        assert_eq!(
            parse_formula_source("abc", false, node_limits)
                .unwrap_err()
                .kind,
            MathErrorKind::NodeLimit
        );

        let mut matrix_limits = DEFAULT_LIMITS;
        matrix_limits.max_matrix_cells = 1;
        assert_eq!(
            parse_formula_source(r"\begin{matrix}a&b\end{matrix}", false, matrix_limits)
                .unwrap_err()
                .kind,
            MathErrorKind::MatrixCellLimit
        );
    }

    #[test]
    fn validation_runs_before_pulldown_latex() {
        assert_eq!(
            parse_formula_source(r"\def\x{1}\x", false, DEFAULT_LIMITS)
                .unwrap_err()
                .kind,
            MathErrorKind::ForbiddenCommand
        );
    }

    #[test]
    fn display_math_accepts_unscoped_line_breaks_without_rewriting_nested_matrices() {
        let multiline = parse_formula_source(r"x=1\\y=2", true, DEFAULT_LIMITS).unwrap();
        assert!(
            multiline
                .arena
                .nodes
                .iter()
                .any(|node| matches!(node, MathNode::Matrix { .. }))
        );

        assert!(!has_unscoped_line_break(r"\begin{matrix}a\\b\end{matrix}"));
        assert!(has_unscoped_line_break(
            r"\begin{matrix}a\\b\end{matrix}\\c"
        ));
    }
}
