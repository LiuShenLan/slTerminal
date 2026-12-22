use std::collections::{HashMap, VecDeque};

use gpui::{Bounds, Hsla, Pixels, ShapedLine, SharedString};
use slterm_document::DocumentId;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FontMetricsKey {
    pub(crate) family: SharedString,
    pub(crate) font_size_bits: u32,
    pub(crate) cell_width_bits: u32,
    pub(crate) line_height_bits: u32,
}

/// 结构性布局失效键；正文变化由逐行内容键自行失效，不再清空整块缓存。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TextLayoutKey {
    pub(crate) document_id: DocumentId,
    pub(crate) language_revision: u64,
    pub(crate) font: FontMetricsKey,
    pub(crate) wrap_width_bits: u32,
    pub(crate) soft_wrap: bool,
    pub(crate) first_visible_column: usize,
    pub(crate) dpi_bits: u32,
    pub(crate) theme_revision: u64,
}

#[derive(Clone, Copy)]
pub(crate) struct LayoutMetrics {
    pub(crate) bounds: Bounds<Pixels>,
    pub(crate) cell_width: Pixels,
    pub(crate) line_height: Pixels,
}

impl LayoutMetrics {
    pub(crate) fn visible_columns(&self) -> usize {
        (self.bounds.size.width / self.cell_width).ceil().max(1.0) as usize
    }

    pub(crate) fn visible_whole_columns(&self) -> usize {
        (self.bounds.size.width / self.cell_width).floor() as usize
    }

    pub(crate) fn visible_rows(&self) -> usize {
        (self.bounds.size.height / self.line_height)
            .floor()
            .max(1.0) as usize
    }
}

#[derive(Clone, PartialEq)]
pub(crate) struct ThemeFingerprint {
    pub(crate) foreground: Hsla,
    pub(crate) accent: Hsla,
    pub(crate) muted_foreground: Hsla,
    pub(crate) info_foreground: Hsla,
    pub(crate) success_foreground: Hsla,
    pub(crate) warning_foreground: Hsla,
    pub(crate) mono_font_family: SharedString,
    pub(crate) mono_font_size: Pixels,
}

impl ThemeFingerprint {
    pub(crate) fn capture(theme: &gpui_component::Theme, mono_font_size: Pixels) -> Self {
        Self {
            foreground: theme.foreground,
            accent: theme.accent,
            muted_foreground: theme.muted_foreground,
            info_foreground: theme.info_foreground,
            success_foreground: theme.success_foreground,
            warning_foreground: theme.warning_foreground,
            mono_font_family: theme.mono_font_family.clone(),
            mono_font_size,
        }
    }
}

/// 单行 shaping 的内容键；同时绑定语法 runs，避免同文本异上下文错误复用。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct LineLayoutKey {
    pub(crate) text: SharedString,
    pub(crate) display_start: usize,
    pub(crate) syntax_runs: Vec<(usize, usize, String)>,
}

impl LineLayoutKey {
    pub(crate) fn new(
        text: &str,
        display_start: usize,
        spans: &[(std::ops::Range<usize>, String)],
    ) -> Self {
        Self {
            text: text.to_owned().into(),
            display_start,
            syntax_runs: spans
                .iter()
                .map(|(range, capture)| (range.start, range.end, capture.clone()))
                .collect(),
        }
    }
}

#[derive(Default)]
pub(crate) struct LayoutCache {
    key: Option<TextLayoutKey>,
    pub(crate) lines: HashMap<LineLayoutKey, ShapedLine>,
    order: VecDeque<LineLayoutKey>,
    #[cfg(test)]
    hits: usize,
    #[cfg(test)]
    misses: usize,
}

/// 缓存容量上限：前台只保留最近 shaping 的窗口，远距离滚动淘汰旧行。
const LAYOUT_CACHE_CAPACITY: usize = 2048;

impl LayoutCache {
    /// 返回是否沿用同一布局键；结构性维度变化才清空旧行。
    pub(crate) fn activate(&mut self, key: TextLayoutKey) -> bool {
        if self.key.as_ref() == Some(&key) {
            return true;
        }
        self.lines.clear();
        self.order.clear();
        self.key = Some(key);
        false
    }

    pub(crate) fn get(&mut self, key: &LineLayoutKey) -> Option<ShapedLine> {
        let cached = self.lines.get(key).cloned();
        #[cfg(test)]
        if cached.is_some() {
            self.hits += 1;
        } else {
            self.misses += 1;
        }
        cached
    }

    pub(crate) fn insert(&mut self, key: LineLayoutKey, line: ShapedLine) {
        if self.lines.insert(key.clone(), line).is_none() {
            self.order.push_back(key);
        }
        while self.lines.len() > LAYOUT_CACHE_CAPACITY {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.lines.remove(&oldest);
        }
    }

    #[cfg(test)]
    pub(crate) fn stats(&self) -> (usize, usize) {
        (self.hits, self.misses)
    }
}

#[cfg(test)]
mod tests {
    use gpui::ShapedLine;

    use super::{FontMetricsKey, LayoutCache, LineLayoutKey, TextLayoutKey};

    fn key() -> TextLayoutKey {
        TextLayoutKey {
            document_id: "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0f2a".parse().unwrap(),
            language_revision: 0,
            font: FontMetricsKey {
                family: "Mono".into(),
                font_size_bits: 14.0_f32.to_bits(),
                cell_width_bits: 8.0_f32.to_bits(),
                line_height_bits: 20.0_f32.to_bits(),
            },
            wrap_width_bits: 640.0_f32.to_bits(),
            soft_wrap: false,
            first_visible_column: 0,
            dpi_bits: 1.0_f32.to_bits(),
            theme_revision: 0,
        }
    }

    #[test]
    fn cache_invalidates_for_every_layout_key_dimension() {
        let base = key();
        let other_document = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0f2c".parse().unwrap();
        let variants = vec![
            TextLayoutKey {
                document_id: other_document,
                ..base.clone()
            },
            TextLayoutKey {
                language_revision: 1,
                ..base.clone()
            },
            TextLayoutKey {
                font: FontMetricsKey {
                    family: "Other".into(),
                    ..base.font.clone()
                },
                ..base.clone()
            },
            TextLayoutKey {
                font: FontMetricsKey {
                    font_size_bits: 15.0_f32.to_bits(),
                    ..base.font.clone()
                },
                ..base.clone()
            },
            TextLayoutKey {
                font: FontMetricsKey {
                    cell_width_bits: 9.0_f32.to_bits(),
                    ..base.font.clone()
                },
                ..base.clone()
            },
            TextLayoutKey {
                font: FontMetricsKey {
                    line_height_bits: 21.0_f32.to_bits(),
                    ..base.font.clone()
                },
                ..base.clone()
            },
            TextLayoutKey {
                wrap_width_bits: 320.0_f32.to_bits(),
                ..base.clone()
            },
            TextLayoutKey {
                soft_wrap: true,
                ..base.clone()
            },
            TextLayoutKey {
                first_visible_column: 1,
                ..base.clone()
            },
            TextLayoutKey {
                dpi_bits: 2.0_f32.to_bits(),
                ..base.clone()
            },
            TextLayoutKey {
                theme_revision: 1,
                ..base.clone()
            },
        ];

        let mut cache = LayoutCache::default();
        cache.activate(base.clone());
        cache.insert(LineLayoutKey::new("line", 0, &[]), ShapedLine::default());
        assert!(cache.activate(base.clone()));
        assert_eq!(cache.lines.len(), 1);
        for variant in variants {
            cache.activate(base.clone());
            cache.insert(LineLayoutKey::new("line", 0, &[]), ShapedLine::default());
            assert!(!cache.activate(variant));
            assert!(cache.lines.is_empty());
        }
    }
}

#[cfg(test)]
mod layout_cache_tests {
    use gpui::ShapedLine;

    use super::*;

    /// 超过容量后按插入顺序淘汰最旧行，正常规模不淘汰。
    #[test]
    fn layout_cache_pruning_keeps_recent_lines_within_capacity() {
        let mut cache = LayoutCache::default();
        for row in 0..LAYOUT_CACHE_CAPACITY {
            cache.insert(
                LineLayoutKey::new(&format!("line{row}"), 0, &[]),
                ShapedLine::default(),
            );
        }
        assert_eq!(cache.lines.len(), LAYOUT_CACHE_CAPACITY, "容量内不得淘汰");

        for row in LAYOUT_CACHE_CAPACITY..LAYOUT_CACHE_CAPACITY + 1000 {
            cache.insert(
                LineLayoutKey::new(&format!("line{row}"), 0, &[]),
                ShapedLine::default(),
            );
        }
        assert_eq!(cache.lines.len(), LAYOUT_CACHE_CAPACITY, "淘汰后必须有界");
        assert!(
            cache.lines.contains_key(&LineLayoutKey::new(
                &format!("line{}", LAYOUT_CACHE_CAPACITY + 999),
                0,
                &[]
            )),
            "最近插入行必须保留"
        );
        assert!(
            !cache
                .lines
                .contains_key(&LineLayoutKey::new("line0", 0, &[])),
            "最旧行必须淘汰"
        );
    }
}
