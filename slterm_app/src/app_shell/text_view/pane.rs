//! Rope Editor 与只读 Paged 共用的窗格层：主题 revision、画布度量、滚动夹取、
//! 行矩形、选区与正文绘制。视图只提供各自的行物化与装饰。

use std::ops::Range;

use gpui::{
    App, Bounds, Font, Hsla, Pixels, Point, ShapedLine, SharedString, TextAlign, TextRun, Window,
    fill, point, px, size,
};
use gpui_component::Theme;
use slterm_document::DocumentId;

use super::layout::{
    FontMetricsKey, LayoutCache, LayoutMetrics, LineLayoutKey, TextLayoutKey, ThemeFingerprint,
};
use super::metrics::DisplayMap;
use super::source::VisibleLine;

/// 视口内一行：占位空行只有行偏移，没有真实文本。
pub(crate) struct PaintedRow {
    pub(crate) row: usize,
    pub(crate) line: Option<(ShapedLine, VisibleLine)>,
}

/// 单 run 文本样式构造；字体、颜色与装饰由调用方给定。
pub(crate) fn text_run(len: usize, font: &Font, color: Hsla) -> TextRun {
    TextRun {
        len,
        font: font.clone(),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    }
}

/// 主题 revision 只在文本相关 token 或实际字号变化时推进。
pub(crate) fn advance_theme_revision(
    theme: &Theme,
    font_size: Pixels,
    revision: &mut u64,
    fingerprint: &mut Option<ThemeFingerprint>,
) {
    let captured = ThemeFingerprint::capture(theme, font_size);
    if fingerprint.as_ref() != Some(&captured) {
        *revision = revision.checked_add(1).expect("主题 revision 不得耗尽");
        *fingerprint = Some(captured);
    }
}

/// 等宽行高：字号 × 1.45 取整，下界 12px。
pub(crate) fn line_height_for(font_size: Pixels) -> Pixels {
    px((font_size.as_f32() * 1.45).round().max(12.0))
}

/// 单字符 "M" 的 shaping 宽度即等宽单元格宽度。
pub(crate) fn cell_width_for(
    window: &mut Window,
    font: &Font,
    font_size: Pixels,
    foreground: Hsla,
) -> Pixels {
    window
        .text_system()
        .shape_line(
            SharedString::new_static("M"),
            font_size,
            &[text_run(1, font, foreground)],
            None,
        )
        .width
}

/// 激活结构性布局键；任一维度变化时清空行 shaping 缓存。
#[allow(clippy::too_many_arguments)]
pub(crate) fn activate_layout_cache(
    cache: &mut LayoutCache,
    document_id: DocumentId,
    language_revision: u64,
    font: &Font,
    font_size: Pixels,
    metrics: LayoutMetrics,
    wrap_width: Pixels,
    soft_wrap: bool,
    first_visible_column: usize,
    dpi: f32,
    theme_revision: u64,
) -> bool {
    cache.activate(TextLayoutKey {
        document_id,
        language_revision,
        font: FontMetricsKey {
            family: font.family.clone(),
            font_size_bits: font_size.as_f32().to_bits(),
            cell_width_bits: metrics.cell_width.as_f32().to_bits(),
            line_height_bits: metrics.line_height.as_f32().to_bits(),
        },
        wrap_width_bits: wrap_width.as_f32().to_bits(),
        soft_wrap,
        first_visible_column,
        dpi_bits: dpi.to_bits(),
        theme_revision,
    })
}

/// 从缓存取行 shaping，未命中时调用给定 runs 构造并写回。
/// 返回新构造时的 runs 供测试探针核验真实 shaping 输入。
pub(crate) fn shape_line_cached(
    cache: &mut LayoutCache,
    window: &mut Window,
    font_size: Pixels,
    line: &VisibleLine,
    spans: Vec<(Range<usize>, String)>,
    make_runs: impl FnOnce(Vec<(Range<usize>, String)>) -> Vec<TextRun>,
) -> (ShapedLine, Option<Vec<TextRun>>) {
    let key = LineLayoutKey::new(line.text(), line.display_start(), &spans);
    if let Some(shaped) = cache.get(&key) {
        return (shaped, None);
    }
    let runs = make_runs(spans);
    let shaped = window.text_system().shape_line(
        SharedString::from(line.text().to_owned()),
        font_size,
        &runs,
        None,
    );
    cache.insert(key, shaped.clone());
    (shaped, Some(runs))
}

/// 滚轮像素余量换算整行步数；余量保留到下一事件累计。
pub(crate) fn wheel_scroll_lines(remainder: &mut f32, pixels: f32, line_height: Pixels) -> i32 {
    *remainder += pixels;
    let lines = (*remainder / line_height.as_f32().max(1.0)).trunc() as i32;
    *remainder -= lines as f32 * line_height.as_f32();
    lines
}

/// 正方向向上滚、负方向向下滚并夹紧真实行范围。
pub(crate) fn scroll_rows_by(scroll_line: usize, lines: i32, max_row: usize) -> usize {
    if lines > 0 {
        scroll_line.saturating_sub(lines as usize)
    } else if lines < 0 {
        scroll_line
            .saturating_add(lines.unsigned_abs() as usize)
            .min(max_row)
    } else {
        scroll_line
    }
}

/// 纵向揭示：光标行超出视口时只移动到刚好可见。
pub(crate) fn reveal_row(scroll_line: &mut usize, row: usize, visible_rows: usize) {
    if row < *scroll_line {
        *scroll_line = row;
    } else if row >= scroll_line.saturating_add(visible_rows) {
        *scroll_line = row.saturating_add(1).saturating_sub(visible_rows);
    }
}

/// 横向揭示：光标列超出视口时只移动到刚好可见。
pub(crate) fn reveal_column(scroll_column: &mut usize, column: usize, visible_columns: usize) {
    if column < *scroll_column {
        *scroll_column = column;
    } else if column > scroll_column.saturating_add(visible_columns) {
        *scroll_column = column - visible_columns;
    }
}

/// 视口单元格坐标：显示列（四舍五入）与行偏移（向下取整）。
pub(crate) fn viewport_column(x: Pixels, cell_width: Pixels) -> usize {
    (x / cell_width).round() as usize
}

pub(crate) fn viewport_row_offset(y: Pixels, line_height: Pixels) -> usize {
    (y / line_height).floor() as usize
}

/// 可见行的水平起点列：软换行使用显示段起点，非换行使用首可视列。
pub(crate) fn horizontal_start(wrap: bool, line: &VisibleLine, scroll_column: usize) -> usize {
    if wrap {
        line.display_start()
    } else {
        scroll_column
    }
}

/// 行列对应的屏幕坐标原点。
pub(crate) fn grid_point(
    metrics: LayoutMetrics,
    row: usize,
    column: usize,
    horizontal_start: usize,
) -> Point<Pixels> {
    point(
        metrics.bounds.origin.x + metrics.cell_width * (column as f32 - horizontal_start as f32),
        metrics.bounds.origin.y + metrics.line_height * row as f32,
    )
}

/// 列区间对应的行内矩形。
pub(crate) fn span_bounds(
    metrics: LayoutMetrics,
    row: usize,
    start_column: usize,
    end_column: usize,
    horizontal_start: usize,
) -> Bounds<Pixels> {
    Bounds {
        origin: grid_point(metrics, row, start_column, horizontal_start),
        size: size(
            metrics.cell_width * (end_column - start_column) as f32,
            metrics.line_height,
        ),
    }
}

/// 选区背景：逐可见行提交真实 quad，`on_paint` 只在提交点调用。
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_selection(
    rows: &[PaintedRow],
    selection: &Range<usize>,
    metrics: LayoutMetrics,
    scroll_column: usize,
    wrap: bool,
    map: &DisplayMap,
    color: Hsla,
    window: &mut Window,
    mut on_paint: impl FnMut(),
) {
    for painted in rows {
        let Some((_, line)) = &painted.line else {
            continue;
        };
        let range = line.byte_range();
        let start = selection.start.max(range.start);
        let end = selection.end.min(range.end);
        if start >= end {
            continue;
        }
        let (Some(x0), Some(x1)) = (
            map.column_at_from(line.text(), start - range.start, line.display_start()),
            map.column_at_from(line.text(), end - range.start, line.display_start()),
        ) else {
            continue;
        };
        let bounds = span_bounds(
            metrics,
            painted.row,
            x0,
            x1,
            horizontal_start(wrap, line, scroll_column),
        );
        on_paint();
        window.paint_quad(fill(bounds, color));
    }
}

/// 可见行 shaping 文本；只绘制已物化行。
pub(crate) fn paint_text(
    rows: &[PaintedRow],
    metrics: LayoutMetrics,
    scroll_column: usize,
    wrap: bool,
    window: &mut Window,
    cx: &mut App,
) {
    for painted in rows {
        let Some((shaped, line)) = &painted.line else {
            continue;
        };
        let origin = grid_point(
            metrics,
            painted.row,
            line.display_start(),
            horizontal_start(wrap, line, scroll_column),
        );
        let _ = shaped.paint(
            origin,
            metrics.line_height,
            TextAlign::Left,
            None,
            window,
            cx,
        );
    }
}
