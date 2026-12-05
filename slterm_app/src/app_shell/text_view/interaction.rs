//! 文本交互的纯命中与光标解析：绘制层与测试共用同一规则。

use gpui::{Bounds, CursorStyle, Pixels, Point};

/// 文本内容区的鼠标指针：只在正文矩形内使用 I-beam，行号槽与状态栏保持箭头。
pub(crate) fn text_area_cursor(point: Point<Pixels>, bounds: Bounds<Pixels>) -> CursorStyle {
    let inside = point.x >= bounds.origin.x
        && point.x <= bounds.origin.x + bounds.size.width
        && point.y >= bounds.origin.y
        && point.y <= bounds.origin.y + bounds.size.height;
    if inside {
        CursorStyle::IBeam
    } else {
        CursorStyle::Arrow
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, px, size};

    #[test]
    fn text_surface_cursor_returns_ibeam_inside_and_arrow_outside() {
        let bounds = Bounds {
            origin: point(px(10.0), px(20.0)),
            size: size(px(100.0), px(50.0)),
        };
        assert_eq!(
            text_area_cursor(point(px(10.0), px(20.0)), bounds),
            CursorStyle::IBeam
        );
        assert_eq!(
            text_area_cursor(point(px(50.0), px(40.0)), bounds),
            CursorStyle::IBeam
        );
        assert_eq!(
            text_area_cursor(point(px(9.0), px(30.0)), bounds),
            CursorStyle::Arrow
        );
        assert_eq!(
            text_area_cursor(point(px(50.0), px(71.0)), bounds),
            CursorStyle::Arrow
        );
    }
}
