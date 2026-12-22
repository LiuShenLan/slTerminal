//! 固定数学字体的零拷贝 OpenType MATH 访问层。

use std::sync::OnceLock;

use ttf_parser::math::{Constants, GlyphConstruction, GlyphPart};
use ttf_parser::{Face, GlyphId, OutlineBuilder, Rect};

use super::ir::FontVariant;

pub(crate) static FONT_BYTES: &[u8] = include_bytes!("../../assets/fonts/LatinModernMath.otf");

const MAX_ASSEMBLY_PARTS: usize = 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct MathFontError;

/// Latin Modern Math 在进程内只解析一次；Face 只借用静态字体字节，不复制约 716 KiB 资源。
fn face() -> Result<&'static Face<'static>, MathFontError> {
    static FACE: OnceLock<Option<Face<'static>>> = OnceLock::new();
    FACE.get_or_init(|| Face::parse(FONT_BYTES, 0).ok())
        .as_ref()
        .ok_or(MathFontError)
}

fn math_constants() -> Result<Constants<'static>, MathFontError> {
    face()?
        .tables()
        .math
        .and_then(|math| math.constants)
        .ok_or(MathFontError)
}

macro_rules! constant_value {
    ($c:expr, $constant:expr, [$($variant:ident => $getter:ident),+ $(,)?]) => {
        match $constant {
            $( MathConstant::$variant => $c.$getter().value, )+
            MathConstant::DelimitedSubFormulaMinHeight => unreachable!(),
        }
    };
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct MathFont;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct GlyphMetrics {
    pub(crate) advance: f32,
    pub(crate) height: f32,
    pub(crate) depth: f32,
    pub(crate) x_min: f32,
    pub(crate) x_max: f32,
    pub(crate) italic_correction: f32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum MathConstant {
    AxisHeight,
    DelimitedSubFormulaMinHeight,
    FractionNumeratorShiftUp,
    FractionNumeratorDisplayShiftUp,
    FractionDenominatorShiftDown,
    FractionDenominatorDisplayShiftDown,
    FractionNumeratorGapMin,
    FractionNumeratorDisplayGapMin,
    FractionRuleThickness,
    FractionDenominatorGapMin,
    FractionDenominatorDisplayGapMin,
    SubscriptShiftDown,
    SubscriptTopMax,
    SubscriptBaselineDropMin,
    SuperscriptShiftUp,
    SuperscriptBottomMin,
    SuperscriptBaselineDropMax,
    SubSuperscriptGapMin,
    SuperscriptBottomMaxWithSubscript,
    SpaceAfterScript,
    UpperLimitGapMin,
    UpperLimitBaselineRiseMin,
    LowerLimitGapMin,
    LowerLimitBaselineDropMin,
    RadicalVerticalGap,
    RadicalDisplayVerticalGap,
    RadicalRuleThickness,
    RadicalExtraAscender,
    RadicalKernBeforeDegree,
    AccentBaseHeight,
    OverbarVerticalGap,
    OverbarRuleThickness,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct StretchPart {
    pub(crate) glyph_id: GlyphId,
    /// 沿伸展方向的 design-unit 原点；vertical 为自底向上，horizontal 为自左向右。
    pub(crate) origin: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum StretchGlyph {
    Single {
        glyph_id: GlyphId,
        advance: f32,
    },
    Assembly {
        parts: Vec<StretchPart>,
        advance: f32,
    },
}

impl StretchGlyph {
    fn advance(&self) -> f32 {
        match self {
            Self::Single { advance, .. } | Self::Assembly { advance, .. } => *advance,
        }
    }
}

impl MathFont {
    pub(crate) fn load() -> Result<Self, MathFontError> {
        let parsed = face()?;
        if parsed.tables().math.is_none() {
            return Err(MathFontError);
        }
        Ok(Self)
    }

    pub(crate) fn units_per_em(self) -> Result<u16, MathFontError> {
        Ok(face()?.units_per_em())
    }

    pub(crate) fn glyph_id(self, character: char) -> Result<GlyphId, MathFontError> {
        face()?.glyph_index(character).ok_or(MathFontError)
    }

    pub(crate) fn styled_glyph(
        self,
        character: char,
        variant: FontVariant,
    ) -> Result<GlyphId, MathFontError> {
        let styled = map_variant(variant, character);
        face()?
            .glyph_index(styled)
            .or_else(|| face().ok()?.glyph_index(character))
            .ok_or(MathFontError)
    }

    pub(crate) fn glyph_metrics(
        self,
        glyph: GlyphId,
        pixel_size: f32,
    ) -> Result<GlyphMetrics, MathFontError> {
        let face = face()?;
        let scale = pixel_size / face.units_per_em() as f32;
        let bounds = face.glyph_bounding_box(glyph);
        let (height, depth, x_min, x_max) = bounds.map_or((0.0, 0.0, 0.0, 0.0), |bounds| {
            (
                bounds.y_max as f32 * scale,
                -(bounds.y_min as f32) * scale,
                bounds.x_min as f32 * scale,
                bounds.x_max as f32 * scale,
            )
        });
        let advance = face.glyph_hor_advance(glyph).unwrap_or(0) as f32 * scale;
        let italic_correction = face
            .tables()
            .math
            .and_then(|math| math.glyph_info)
            .and_then(|info| info.italic_corrections)
            .and_then(|values| values.get(glyph))
            .map_or(0.0, |value| value.value as f32 * scale);
        Ok(GlyphMetrics {
            advance,
            height,
            depth,
            x_min,
            x_max,
            italic_correction,
        })
    }

    pub(crate) fn constant(
        self,
        constant: MathConstant,
        pixel_size: f32,
    ) -> Result<f32, MathFontError> {
        let face = face()?;
        let c = math_constants()?;
        if constant == MathConstant::DelimitedSubFormulaMinHeight {
            return Ok(c.delimited_sub_formula_min_height() as f32 * pixel_size
                / face.units_per_em() as f32);
        }
        let value = constant_value!(c, constant, [
            AxisHeight => axis_height,
            FractionNumeratorShiftUp => fraction_numerator_shift_up,
            FractionNumeratorDisplayShiftUp => fraction_numerator_display_style_shift_up,
            FractionDenominatorShiftDown => fraction_denominator_shift_down,
            FractionDenominatorDisplayShiftDown => fraction_denominator_display_style_shift_down,
            FractionNumeratorGapMin => fraction_numerator_gap_min,
            FractionNumeratorDisplayGapMin => fraction_num_display_style_gap_min,
            FractionRuleThickness => fraction_rule_thickness,
            FractionDenominatorGapMin => fraction_denominator_gap_min,
            FractionDenominatorDisplayGapMin => fraction_denom_display_style_gap_min,
            SubscriptShiftDown => subscript_shift_down,
            SubscriptTopMax => subscript_top_max,
            SubscriptBaselineDropMin => subscript_baseline_drop_min,
            SuperscriptShiftUp => superscript_shift_up,
            SuperscriptBottomMin => superscript_bottom_min,
            SuperscriptBaselineDropMax => superscript_baseline_drop_max,
            SubSuperscriptGapMin => sub_superscript_gap_min,
            SuperscriptBottomMaxWithSubscript => superscript_bottom_max_with_subscript,
            SpaceAfterScript => space_after_script,
            UpperLimitGapMin => upper_limit_gap_min,
            UpperLimitBaselineRiseMin => upper_limit_baseline_rise_min,
            LowerLimitGapMin => lower_limit_gap_min,
            LowerLimitBaselineDropMin => lower_limit_baseline_drop_min,
            RadicalVerticalGap => radical_vertical_gap,
            RadicalDisplayVerticalGap => radical_display_style_vertical_gap,
            RadicalRuleThickness => radical_rule_thickness,
            RadicalExtraAscender => radical_extra_ascender,
            RadicalKernBeforeDegree => radical_kern_before_degree,
            AccentBaseHeight => accent_base_height,
            OverbarVerticalGap => overbar_vertical_gap,
            OverbarRuleThickness => overbar_rule_thickness,
        ]);
        Ok(value as f32 * pixel_size / face.units_per_em() as f32)
    }

    pub(crate) fn script_scale(self, script_script: bool) -> Result<f32, MathFontError> {
        let c = math_constants()?;
        let percent = if script_script {
            c.script_script_percent_scale_down()
        } else {
            c.script_percent_scale_down()
        };
        Ok(percent as f32 / 100.0)
    }

    pub(crate) fn display_operator_min_height(self, pixel_size: f32) -> Result<f32, MathFontError> {
        let face = face()?;
        let c = math_constants()?;
        Ok(c.display_operator_min_height() as f32 * pixel_size / face.units_per_em() as f32)
    }

    pub(crate) fn radical_degree_raise(self) -> Result<f32, MathFontError> {
        let c = math_constants()?;
        Ok(c.radical_degree_bottom_raise_percent() as f32 / 100.0)
    }

    pub(crate) fn vertical_stretch(
        self,
        glyph: GlyphId,
        target_pixels: f32,
        pixel_size: f32,
    ) -> Result<Option<StretchGlyph>, MathFontError> {
        self.stretch(glyph, target_pixels, pixel_size, true)
    }

    pub(crate) fn horizontal_stretch(
        self,
        glyph: GlyphId,
        target_pixels: f32,
        pixel_size: f32,
    ) -> Result<Option<StretchGlyph>, MathFontError> {
        self.stretch(glyph, target_pixels, pixel_size, false)
    }

    fn stretch(
        self,
        glyph: GlyphId,
        target_pixels: f32,
        pixel_size: f32,
        vertical: bool,
    ) -> Result<Option<StretchGlyph>, MathFontError> {
        if !target_pixels.is_finite() || !pixel_size.is_finite() || pixel_size <= 0.0 {
            return Err(MathFontError);
        }
        let face = face()?;
        let math_variants = face
            .tables()
            .math
            .and_then(|math| math.variants)
            .ok_or(MathFontError)?;
        let construction = if vertical {
            math_variants.vertical_constructions.get(glyph)
        } else {
            math_variants.horizontal_constructions.get(glyph)
        };
        let Some(construction) = construction else {
            return Ok(None);
        };
        let target = target_pixels * face.units_per_em() as f32 / pixel_size;
        if let Some(single) = select_variant(construction, target)
            && (single.advance() >= target || construction.assembly.is_none())
        {
            return Ok(Some(single));
        }
        let Some(assembly) = construction.assembly else {
            return Ok(select_variant(construction, target));
        };
        let parts: Vec<GlyphPart> = assembly.parts.into_iter().collect();
        let recipe = assemble(&parts, math_variants.min_connector_overlap, target);
        Ok(recipe.or_else(|| select_variant(construction, target)))
    }

    pub(crate) fn outline(
        self,
        glyph: GlyphId,
        builder: &mut impl OutlineBuilder,
    ) -> Result<Option<Rect>, MathFontError> {
        Ok(face()?.outline_glyph(glyph, builder))
    }
}

fn select_variant(construction: GlyphConstruction<'static>, target: f32) -> Option<StretchGlyph> {
    let mut largest = None;
    for variant in construction.variants {
        let candidate = StretchGlyph::Single {
            glyph_id: variant.variant_glyph,
            advance: variant.advance_measurement as f32,
        };
        if variant.advance_measurement as f32 >= target {
            return Some(candidate);
        }
        largest = Some(candidate);
    }
    largest
}

fn assemble(parts: &[GlyphPart], min_overlap: u16, target: f32) -> Option<StretchGlyph> {
    if parts.is_empty() {
        return None;
    }
    let mut repeats = vec![1usize; parts.len()];
    let mut total_parts = parts.len();
    let mut advance = assembly_advance(parts);
    let extenders: Vec<usize> = parts
        .iter()
        .enumerate()
        .filter_map(|(index, part)| part.part_flags.extender().then_some(index))
        .collect();
    let mut extender_cursor = 0usize;
    while advance < target && total_parts < MAX_ASSEMBLY_PARTS && !extenders.is_empty() {
        let index = extenders[extender_cursor % extenders.len()];
        let part = parts[index];
        let overlap = connector_overlap(part, part, min_overlap) as f32;
        advance += part.full_advance as f32 - overlap;
        repeats[index] += 1;
        total_parts += 1;
        extender_cursor += 1;
    }

    let mut expanded = Vec::with_capacity(total_parts);
    for (part, count) in parts.iter().zip(repeats) {
        expanded.extend(std::iter::repeat_n(*part, count));
    }
    let mut positions = Vec::with_capacity(expanded.len());
    let mut origin = 0.0;
    for (index, part) in expanded.iter().enumerate() {
        positions.push(StretchPart {
            glyph_id: part.glyph_id,
            origin,
        });
        if let Some(next) = expanded.get(index + 1) {
            origin +=
                part.full_advance as f32 - connector_overlap(*part, *next, min_overlap) as f32;
        }
    }
    let advance = origin + expanded.last()?.full_advance as f32;
    Some(StretchGlyph::Assembly {
        parts: positions,
        advance,
    })
}

fn assembly_advance(parts: &[GlyphPart]) -> f32 {
    let advances: f32 = parts.iter().map(|part| part.full_advance as f32).sum();
    let overlaps: f32 = parts
        .windows(2)
        .map(|pair| connector_overlap(pair[0], pair[1], 0) as f32)
        .sum();
    advances - overlaps
}

fn connector_overlap(first: GlyphPart, second: GlyphPart, minimum: u16) -> u16 {
    first
        .end_connector_length
        .min(second.start_connector_length)
        .min(minimum)
}

fn map_variant(variant: FontVariant, character: char) -> char {
    // 不使用 `use FontVariant::*`：crate 级 `clippy::enum_glob_use` 禁全域导入。
    use FontVariant::{
        Bold, BoldFraktur, BoldItalic, BoldSansSerif, BoldScript, DoubleStruck, Fraktur, Italic,
        Monospace, SansSerif, SansSerifBoldItalic, SansSerifItalic, Script,
    };
    let base = character as u32;
    let codepoint = match (variant, character) {
        (BoldScript, 'A'..='Z') => base + 0x1D48F,
        (BoldScript, 'a'..='z') => base + 0x1D489,
        (BoldItalic, 'A'..='Z') => base + 0x1D427,
        (BoldItalic, 'a'..='z') => base + 0x1D421,
        (BoldItalic, '\u{0391}'..='\u{03A1}' | '\u{03A3}'..='\u{03A9}') => base + 0x1D38B,
        (BoldItalic, '\u{03B1}'..='\u{03C9}') => base + 0x1D385,
        (Bold, 'A'..='Z') => base + 0x1D3BF,
        (Bold, 'a'..='z') => base + 0x1D3B9,
        (Bold, '\u{0391}'..='\u{03A1}' | '\u{03A3}'..='\u{03A9}') => base + 0x1D317,
        (Bold, '\u{03B1}'..='\u{03C9}') => base + 0x1D311,
        (Bold, '0'..='9') => base + 0x1D79E,
        (Fraktur, 'A' | 'B' | 'D'..='G' | 'J'..='Q' | 'S'..='Y') => base + 0x1D4C3,
        (Fraktur, 'C') => base + 0x20EA,
        (Fraktur, 'H' | 'I') => base + 0x20C4,
        (Fraktur, 'R') => base + 0x20CA,
        (Fraktur, 'Z') => base + 0x20CE,
        (Fraktur, 'a'..='z') => base + 0x1D4BD,
        (Script, 'A' | 'C' | 'D' | 'G' | 'J' | 'K' | 'N'..='Q' | 'S'..='Z') => base + 0x1D45B,
        (Script, 'B') => base + 0x20EA,
        (Script, 'E' | 'F') => base + 0x20EB,
        (Script, 'H') => base + 0x20C3,
        (Script, 'I') => base + 0x20C7,
        (Script, 'L') => base + 0x20C6,
        (Script, 'M') => base + 0x20E6,
        (Script, 'R') => base + 0x20C9,
        (Script, 'a'..='d' | 'f' | 'h'..='n' | 'p'..='z') => base + 0x1D455,
        (Script, 'e') => base + 0x20CA,
        (Script, 'g') => base + 0x20A3,
        (Script, 'o') => base + 0x20C5,
        (Monospace, 'A'..='Z') => base + 0x1D62F,
        (Monospace, 'a'..='z') => base + 0x1D629,
        (Monospace, '0'..='9') => base + 0x1D7C6,
        (SansSerif, 'A'..='Z') => base + 0x1D55F,
        (SansSerif, 'a'..='z') => base + 0x1D559,
        (SansSerif, '0'..='9') => base + 0x1D7B2,
        (DoubleStruck, 'A' | 'B' | 'D'..='G' | 'I'..='M' | 'O' | 'S'..='Y') => base + 0x1D4F7,
        (DoubleStruck, 'C') => base + 0x20BF,
        (DoubleStruck, 'H') => base + 0x20C5,
        (DoubleStruck, 'N') => base + 0x20C7,
        (DoubleStruck, 'P' | 'Q') => base + 0x20C9,
        (DoubleStruck, 'R') => base + 0x20CB,
        (DoubleStruck, 'Z') => base + 0x20CA,
        (DoubleStruck, 'a'..='z') => base + 0x1D4F1,
        (DoubleStruck, '0'..='9') => base + 0x1D7A8,
        (Italic, 'A'..='Z') => base + 0x1D3F3,
        (Italic, 'a'..='g' | 'i'..='z') => base + 0x1D3ED,
        (Italic, 'h') => base + 0x20A6,
        (Italic, '\u{0391}'..='\u{03A1}' | '\u{03A3}'..='\u{03A9}') => base + 0x1D351,
        (Italic, '\u{03B1}'..='\u{03C9}') => base + 0x1D34B,
        (BoldFraktur, 'A'..='Z') => base + 0x1D52B,
        (BoldFraktur, 'a'..='z') => base + 0x1D525,
        (SansSerifBoldItalic, 'A'..='Z') => base + 0x1D5FB,
        (SansSerifBoldItalic, 'a'..='z') => base + 0x1D5F5,
        (SansSerifItalic, 'A'..='Z') => base + 0x1D5D7,
        (SansSerifItalic, 'a'..='z') => base + 0x1D5C1,
        (BoldSansSerif, 'A'..='Z') => base + 0x1D593,
        (BoldSansSerif, 'a'..='z') => base + 0x1D58D,
        (BoldSansSerif, '0'..='9') => base + 0x1D7BC,
        _ => base,
    };
    char::from_u32(codepoint).unwrap_or(character)
}

#[cfg(test)]
mod tests {
    use sha2::{Digest, Sha256};

    use super::*;

    const EXPECTED_SHA256: [u8; 32] = [
        0x60, 0x75, 0x56, 0x2b, 0x77, 0x1f, 0x8b, 0x82, 0xf0, 0xc1, 0x79, 0xe3, 0x63, 0x38, 0x96,
        0x84, 0xf2, 0xdd, 0x09, 0xde, 0x30, 0x03, 0x82, 0x69, 0xe2, 0x62, 0x8e, 0x50, 0x4b, 0xd7,
        0xbe, 0x0f,
    ];

    #[test]
    fn bundled_font_bytes_are_the_reviewed_asset() {
        let digest = Sha256::digest(FONT_BYTES);
        assert_eq!(&digest[..], &EXPECTED_SHA256);
    }

    #[test]
    fn bundled_font_exposes_math_metrics_and_core_glyphs() {
        let font = MathFont::load().expect("reviewed font must parse");
        assert_eq!(font.units_per_em().unwrap(), 1000);
        assert!(face().unwrap().tables().math.is_some());
        for character in ['x', '0', '+', '=', 'α', '∑', '∫', '√'] {
            assert!(
                font.glyph_id(character).is_ok(),
                "missing glyph {character}"
            );
        }
        let paren = font.glyph_id('(').unwrap();
        assert!(font.vertical_stretch(paren, 1.0, 16.0).unwrap().is_some());
    }

    #[test]
    fn vertical_stretch_selects_variant_then_bounded_assembly() {
        let font = MathFont::load().unwrap();
        let paren = font.glyph_id('(').unwrap();
        let normal = font.vertical_stretch(paren, 30.0, 16.0).unwrap().unwrap();
        assert!(matches!(normal, StretchGlyph::Single { .. }));

        let huge = font.vertical_stretch(paren, 500.0, 16.0).unwrap().unwrap();
        let StretchGlyph::Assembly { parts, advance } = huge else {
            panic!("huge delimiter should use assembly")
        };
        assert!(parts.len() > 1 && parts.len() <= MAX_ASSEMBLY_PARTS);
        assert!(
            parts
                .windows(2)
                .all(|pair| pair[0].origin <= pair[1].origin)
        );
        assert!(advance > 0.0);
    }
}
