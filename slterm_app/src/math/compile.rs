//! Markdown 数学的高层编译入口。
//!
//! 解析与排版只在这里汇合。

use super::layout::{MathLayout, layout_formula};
use super::parser::parse_formula_source;
use super::{MathError, MathLimits};

pub(crate) fn compile_formula_source(
    source: &str,
    display: bool,
    pixel_size: f32,
    pixels_per_point: f32,
    limits: MathLimits,
) -> Result<MathLayout, MathError> {
    let formula = parse_formula_source(source, display, limits)?;
    layout_formula(
        &formula,
        pixel_size * super::OPTICAL_SCALE,
        pixels_per_point,
        limits,
    )
}

pub(super) fn brace_unbraced_fraction_arguments(source: &str) -> Option<String> {
    let mut normalized = String::with_capacity(source.len());
    let mut copied_until = 0usize;
    let mut offset = 0usize;
    let mut changed = false;

    while offset < source.len() {
        if source.as_bytes()[offset] == b'%' {
            offset = super::validate::skip_comment(source, offset);
            continue;
        }
        if source.as_bytes()[offset] != b'\\' {
            offset += source[offset..].chars().next()?.len_utf8();
            continue;
        }

        let command_start = offset + 1;
        let command_end = super::validate::command_end(source, command_start, false);
        if !matches!(
            &source[command_start..command_end],
            "frac" | "dfrac" | "tfrac"
        ) {
            offset = if command_end == command_start {
                source[command_end..]
                    .chars()
                    .next()
                    .map_or(command_end, |character| command_end + character.len_utf8())
            } else {
                command_end
            };
            continue;
        }

        let Some((first, second)) = two_tex_arguments(source, command_end) else {
            offset = command_end;
            continue;
        };
        if first.2 && second.2 {
            // 继续扫描已分组的参数内部：其中可能还有简写分式，即便外层命令已规范。
            offset = command_end;
            continue;
        }

        normalized.push_str(&source[copied_until..command_end]);
        let mut cursor = command_end;
        for (start, end, grouped) in [first, second] {
            normalized.push_str(&source[cursor..start]);
            if grouped {
                normalized.push_str(&source[start..end]);
            } else {
                normalized.push('{');
                normalized.push_str(&source[start..end]);
                normalized.push('}');
            }
            cursor = end;
        }
        copied_until = cursor;
        offset = cursor;
        changed = true;
    }

    changed.then(|| {
        normalized.push_str(&source[copied_until..]);
        normalized
    })
}

/// `(起点, 终点, 是否已带花括号)`。
type TexArgument = (usize, usize, bool);

fn two_tex_arguments(source: &str, command_end: usize) -> Option<(TexArgument, TexArgument)> {
    let first = tex_argument(source, command_end)?;
    let second = tex_argument(source, first.1)?;
    Some((first, second))
}

fn tex_argument(source: &str, mut offset: usize) -> Option<(usize, usize, bool)> {
    loop {
        let character = source[offset..].chars().next()?;
        if character == '%' {
            offset = super::validate::skip_comment(source, offset);
            continue;
        }
        if !character.is_whitespace() {
            break;
        }
        offset += character.len_utf8();
    }
    let first = source[offset..].chars().next()?;
    if first == '{' {
        return super::parser::brace_group(source, offset)
            .map(|group| (offset, group.end + 1, true));
    }
    if first != '\\' {
        return Some((offset, offset + first.len_utf8(), false));
    }

    let command_start = offset + 1;
    let mut end = super::validate::command_end(source, command_start, false);
    if end == command_start {
        end += source[end..].chars().next()?.len_utf8();
    }
    Some((offset, end, false))
}

#[cfg(test)]
mod tests {
    use super::compile_formula_source;
    use crate::math::DEFAULT_LIMITS;

    const QUADRATIC: &str = r"x=\frac{-b\pm\sqrt{b^2-4ac}}{2a}";
    const CASES: &str = r"f(x)=\begin{cases}x^2,&x\geq 0\\-x,&x<0\end{cases}";
    const MATRIX: &str = r"A=\begin{pmatrix}1&2&3\\4&5&6\\7&8&9\end{pmatrix}";

    #[test]
    fn original_source_never_decodes_entities_or_guesses_missing_row_breaks() {
        let encoded = r"\begin{pmatrix}a&amp;b\\c&amp;d\end{pmatrix}";
        let plain = compile_formula_source(
            r"\begin{pmatrix}a&b\\c&d\end{pmatrix}",
            true,
            18.0,
            1.0,
            DEFAULT_LIMITS,
        )
        .unwrap();
        if let Ok(original) = compile_formula_source(encoded, true, 18.0, 1.0, DEFAULT_LIMITS) {
            assert_ne!(original, plain);
        }
        let damaged = "\\begin{aligned}\na&=b \\\nc&=d\n\\end{aligned}";
        let repaired = compile_formula_source(
            "\\begin{aligned}\na&=b \\\\\nc&=d\n\\end{aligned}",
            true,
            18.0,
            1.0,
            DEFAULT_LIMITS,
        )
        .unwrap();
        if let Ok(original) = compile_formula_source(damaged, true, 18.0, 1.0, DEFAULT_LIMITS) {
            assert_ne!(original, repaired);
        }
    }
}

#[cfg(test)]
mod text_newline_regression {
    use super::*;
    use crate::math::DEFAULT_LIMITS;
    #[test]
    fn tex_text_newlines_never_become_single_glyph_fallback_operations() {
        let source = "\\text{第一行\n第二行}+x";
        let layout =
            compile_formula_source(source, true, 18.0, 1.0, crate::math::DEFAULT_LIMITS).unwrap();
        assert!(
            !layout
                .text
                .iter()
                .any(|op| matches!(op.character, '\r' | '\n'))
        );
        assert!(layout.text.iter().any(|op| op.character == '第'));
        assert!(source.contains('\n'));
    }
    /// 非 ASCII 控制符在下游 lexer 会在字符边界 panic；校验层必须显式拒绝。
    #[test]
    fn non_ascii_control_sequences_are_rejected_without_panicking() {
        for source in [r"\中", r"\é", r"\α", r"\😀", r"\boxed{\中}"] {
            assert!(
                compile_formula_source(source, false, 18.0, 1.0, DEFAULT_LIMITS).is_err(),
                "非 ASCII 控制符必须返回错误而不是 panic: {source:?}"
            );
        }
    }

    /// 呈现替换必须识别注释与转义，不得把注释内花括号当分组或改写注释。
    #[test]
    fn presentation_substitution_respects_comments_and_escapes() {
        for source in [
            "\\boxed{a % }\n b}",
            "\\boxed{a % {\n b}",
            "\\boxed{a \\% }",
            "\\frac% comment\n12",
            "\\boxed{a} % \\boxed{ignored}",
        ] {
            let layout = compile_formula_source(source, false, 18.0, 1.0, DEFAULT_LIMITS)
                .unwrap_or_else(|error| panic!("注释参数公式失败: {source:?}: {error:?}"));
            assert!(
                !layout.glyphs.is_empty() || !layout.text.is_empty(),
                "公式内容不得被注释改写丢失: {source:?}"
            );
        }
    }
}
