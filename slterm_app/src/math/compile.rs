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
        let mut command_end = command_start;
        while source
            .as_bytes()
            .get(command_end)
            .is_some_and(u8::is_ascii_alphabetic)
        {
            command_end += 1;
        }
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
        return grouped_argument_end(source, offset).map(|end| (offset, end, true));
    }
    if first != '\\' {
        return Some((offset, offset + first.len_utf8(), false));
    }

    let mut end = offset + 1;
    let command_start = end;
    while source
        .as_bytes()
        .get(end)
        .is_some_and(u8::is_ascii_alphabetic)
    {
        end += 1;
    }
    if end == command_start {
        end += source[end..].chars().next()?.len_utf8();
    }
    Some((offset, end, false))
}

fn grouped_argument_end(source: &str, start: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut escaped = false;
    let mut index = start;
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
                    return Some(index + 1);
                }
                index += 1;
            }
            _ => index += character.len_utf8(),
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::compile_formula_source;
    use crate::math::DEFAULT_LIMITS;

    const QUADRATIC: &str = r"x=\frac{-b\pm\sqrt{b^2-4ac}}{2a}";
    const CASES: &str = r"f(x)=\begin{cases}x^2,&x\geq 0\\-x,&x<0\end{cases}";
    const MATRIX: &str = r"A=\begin{pmatrix}1&2&3\\4&5&6\\7&8&9\end{pmatrix}";

    #[test]
    fn original_multiline_formulas_keep_operators_and_alignment_rows() {
        let integral =
            "\\widehat{f}(\\xi)\n=\n+ \\int_{-\\infty}^{\\infty} f(x)e^{-2\\pi i x\\xi}\\,dx";
        let aligned = "\\begin{aligned}\na&=b+c\\\\\nd&=e-f\n\\end{aligned}";
        for source in [
            QUADRATIC,
            CASES,
            MATRIX,
            integral,
            aligned,
            r"\frac13+\frac\pi2",
        ] {
            let original = compile_formula_source(source, true, 18.0, 1.0, DEFAULT_LIMITS)
                .unwrap_or_else(|error| panic!("original formula failed: {source:?}: {error:?}"));
            assert!(!original.glyphs.is_empty());
        }
    }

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

    #[test]
    fn original_source_does_not_silently_rewrite_arrows_or_drop_commands() {
        compile_formula_source("a->b", true, 18.0, 1.0, DEFAULT_LIMITS).unwrap();
        assert!(
            compile_formula_source(
                r"\unsupportedSltermMacro{x}",
                true,
                18.0,
                1.0,
                DEFAULT_LIMITS
            )
            .is_err()
        );
        assert!(
            compile_formula_source(r"\input{private.tex}", true, 18.0, 1.0, DEFAULT_LIMITS)
                .is_err()
        );
    }

    #[test]
    fn screenshot_formulas_share_one_successful_compile_path() {
        for source in [QUADRATIC, CASES, MATRIX] {
            let layout = compile_formula_source(source, true, 18.0, 1.0, DEFAULT_LIMITS)
                .unwrap_or_else(|error| panic!("screenshot formula failed: {source:?}: {error:?}"));
            assert!(layout.metrics.width.is_finite() && layout.metrics.width > 0.0);
            assert!(layout.metrics.height.is_finite() && layout.metrics.height > 0.0);
            assert!(!layout.glyphs.is_empty());
        }
    }

    #[test]
    fn unbraced_fraction_arguments_are_canonicalized_before_parsing() {
        let source = r"\displaystyle \int_0^1 x^2\,dx=\frac13+\frac\pi2+\dfrac1{n}";
        compile_formula_source(source, false, 18.0, 1.0, DEFAULT_LIMITS).unwrap();
        compile_formula_source(r"\frac{\frac12}{3}", false, 18.0, 1.0, DEFAULT_LIMITS).unwrap();
    }

    /// 光学补偿必须真正到达 metrics：Latin Modern 的 x-height 是 0.431 em，
    /// 名义 20px 下补偿后应为 0.431 × 20 × [`super::super::OPTICAL_SCALE`]。
    /// 补偿只在 compile_formula_source 单点生效；缓存键、fit、draw 都持名义字号。
    #[test]
    fn optical_scale_reaches_layout_metrics() {
        let layout =
            compile_formula_source("x", false, 20.0, 1.0, DEFAULT_LIMITS).expect("compile");
        let expected = 0.431 * 20.0 * crate::math::OPTICAL_SCALE;
        assert!(
            (layout.metrics.height - expected).abs() < 0.5,
            "x-height {} should be ≈ {expected}",
            layout.metrics.height,
        );
    }

    /// 每个字形都必须能落到位图上：合成器遇到一个失败字形就整张放弃，
    /// 调用方只能回退为公式源码。`\text{ToT Search}` 里的空格曾因此让
    /// 整条公式无法位图渲染。
    #[test]
    fn every_glyph_of_a_text_annotated_formula_rasterizes() {
        let source = concat!(
            r"(F, D_{\text{few}}) \xrightarrow{\text{Prompting}} \boxed{C} ",
            r"\xrightarrow{\text{MultiAgent}}",
            "\n",
            r"  \boxed{(F_{\text{ref}}, F_{\text{neg}})} \xrightarrow{\text{ToT Search}}",
        );
        let rasterizer = crate::math::rasterizer::MathGlyphRasterizer::new().expect("math font");
        for pixel_size in [20.0_f32, 14.0, 9.0] {
            let layout = compile_formula_source(source, true, pixel_size, 1.0, DEFAULT_LIMITS)
                .unwrap_or_else(|error| panic!("compile failed at {pixel_size}: {error:?}"));
            assert!(!layout.glyphs.is_empty());
            for scale in [1.0_f32, 1.5, 2.0] {
                for op in &layout.glyphs {
                    rasterizer
                        .rasterize(op.glyph_id, op.pixel_size * scale)
                        .unwrap_or_else(|error| {
                            panic!(
                                "glyph {} at {:.1}px (scale {scale}) failed: {error:?}",
                                op.glyph_id, op.pixel_size
                            )
                        });
                }
            }
        }
    }
}

#[cfg(test)]
mod text_newline_regression {
    use super::*;
    use crate::math::{DEFAULT_LIMITS, MathErrorKind};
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

    /// validate 与 parser 的最大嵌套深度边界必须一致，含隐式 gathered 包装。
    #[test]
    fn display_depth_budget_matches_parser_boundary() {
        let limit = format!("{}x{}{}", "{".repeat(64), "}".repeat(64), r" \\ y");
        assert!(crate::math::validate(&limit, DEFAULT_LIMITS).is_ok());
        assert!(
            compile_formula_source(&limit, true, 18.0, 1.0, DEFAULT_LIMITS).is_ok(),
            "隐式 gathered 包装不得额外消耗 max_depth"
        );
        let plain = format!("{}{}", "{".repeat(64), "}".repeat(64));
        assert!(compile_formula_source(&plain, true, 18.0, 1.0, DEFAULT_LIMITS).is_ok());
        let fraction = format!("{}{}{}", "{".repeat(62), r"\frac{1}{2}", "}".repeat(62));
        assert!(
            compile_formula_source(&fraction, true, 18.0, 1.0, DEFAULT_LIMITS).is_ok(),
            "Pending 前缀不得额外消耗语法嵌套预算"
        );
        let shorthand = format!("{}{}{}", "{".repeat(64), r"\frac12", "}".repeat(64));
        assert_eq!(
            crate::math::validate(&shorthand, DEFAULT_LIMITS)
                .unwrap_err()
                .kind,
            MathErrorKind::NestingTooDeep,
            "简写分式补括号后的深度必须纳入统一预算"
        );
        assert!(compile_formula_source(&shorthand, true, 18.0, 1.0, DEFAULT_LIMITS).is_err());
        let over = format!("{}x{}{}", "{".repeat(65), "}".repeat(65), r" \\ y");
        assert!(
            compile_formula_source(&over, true, 18.0, 1.0, DEFAULT_LIMITS).is_err(),
            "超过 max_depth 必须在 validate 层拒绝"
        );
    }

    /// 显示公式包装必须用换行终止末尾 `%` 注释，避免吞掉注入的结束环境。
    #[test]
    fn display_wrapper_terminates_trailing_comment_before_end() {
        for source in [
            "a\\\\b % trailing",
            "a\\\\b % \\end{gathered}",
            "x=1 \\\\ y=2 % note",
        ] {
            let layout = compile_formula_source(source, true, 18.0, 1.0, DEFAULT_LIMITS)
                .unwrap_or_else(|error| panic!("注释结尾显示公式失败: {source:?}: {error:?}"));
            assert!(!layout.glyphs.is_empty() || !layout.text.is_empty());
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

    /// 递归替换受统一深度预算约束，注释内嵌套命令不得放大递归深度。
    #[test]
    fn presentation_substitution_depth_is_bounded_and_comments_do_not_nest() {
        let hidden = format!(
            "\\boxed{{a%{}{}\n}}",
            r"\boxed{".repeat(100),
            "}".repeat(100)
        );
        assert!(
            compile_formula_source(&hidden, false, 18.0, 1.0, DEFAULT_LIMITS).is_ok(),
            "注释内花括号不得触发深层递归"
        );
        let at_limit = format!("{}x{}", r"\boxed{".repeat(64), "}".repeat(64));
        assert!(compile_formula_source(&at_limit, false, 18.0, 1.0, DEFAULT_LIMITS).is_ok());
        let over_limit = format!("{}x{}", r"\boxed{".repeat(65), "}".repeat(65));
        assert!(compile_formula_source(&over_limit, false, 18.0, 1.0, DEFAULT_LIMITS).is_err());
    }

    /// 非有限尺寸必须编译失败，不得把 inf/NaN 交给下游布局消费者。
    #[test]
    fn oversized_dimensions_fail_instead_of_infinite_metrics() {
        let huge = format!("\\kern{}pt", "1".repeat(400));
        assert!(
            compile_formula_source(&huge, false, 18.0, 1.0, DEFAULT_LIMITS).is_err(),
            "溢出的长度必须返回错误"
        );
        let finite = compile_formula_source("x + \\kern1pt y", false, 18.0, 1.0, DEFAULT_LIMITS);
        if let Ok(layout) = finite {
            assert!(layout.metrics.width.is_finite());
            assert!(layout.metrics.height.is_finite());
        }
    }
}
