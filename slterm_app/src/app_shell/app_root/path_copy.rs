//! 侧栏复制路径共享实现：路径集合到剪贴板文本与就地确认。

use gpui::{ClipboardItem, Context};
use slterm_path::CanonicalPath;

use super::side_view::SideView;

/// 多目标文本：去空、排序、去重后逐行输出。
pub(super) fn join_path_lines(mut values: Vec<String>) -> String {
    values.retain(|value| !value.is_empty());
    values.sort();
    values.dedup();
    values.join("\n")
}

/// 绝对路径文本：Windows 原生分隔符，无尾部分隔符。
pub(super) fn absolute_paths_text(targets: &[CanonicalPath]) -> String {
    join_path_lines(
        targets
            .iter()
            .map(|path| path.as_path().to_string_lossy().into_owned())
            .collect(),
    )
}

/// 根相对路径文本：统一 `/`，根自身与非 Unicode 组件不产生文本。
pub(super) fn relative_paths_text(root: &CanonicalPath, targets: &[CanonicalPath]) -> String {
    join_path_lines(
        targets
            .iter()
            .filter_map(|path| super::explorer::relative_text(root, path))
            .collect(),
    )
}

impl SideView {
    /// 复制路径的唯一执行体：空文本不写剪贴板、不显示成功反馈。
    fn apply_path_copy_text(&mut self, text: String, cx: &mut Context<'_, Self>) -> bool {
        if text.is_empty() {
            return false;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.copy_feedback
            .mark_copied(cx, |view| &mut view.copy_feedback);
        cx.notify();
        true
    }

    pub(super) fn copy_absolute_path_targets(
        &mut self,
        targets: &[CanonicalPath],
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let text = absolute_paths_text(targets);
        self.apply_path_copy_text(text, cx)
    }

    pub(super) fn copy_relative_path_targets(
        &mut self,
        root: &CanonicalPath,
        targets: &[CanonicalPath],
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let text = relative_paths_text(root, targets);
        self.apply_path_copy_text(text, cx)
    }

    pub(super) fn copy_relative_path_values(
        &mut self,
        values: &[String],
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let text = join_path_lines(values.to_vec());
        self.apply_path_copy_text(text, cx)
    }
}

#[cfg(test)]
mod path_copy_tests {
    use super::*;
    use slterm_path::CanonicalPath;

    fn path(text: &str) -> CanonicalPath {
        CanonicalPath::new(text.to_owned()).unwrap()
    }

    /// 绝对路径使用 Windows 原生分隔符，多目标排序去重逐行输出。
    #[test]
    fn absolute_paths_text_sorts_dedups_and_uses_native_separators() {
        let later = path(r"C:\repo\z.txt");
        let earlier = path(r"C:\repo\a.txt");
        let text = absolute_paths_text(&[later.clone(), earlier.clone(), later]);
        assert_eq!(text, "C:\\repo\\a.txt\nC:\\repo\\z.txt");
    }

    /// 相对路径统一正斜杠；根自身不产生相对文本。
    #[test]
    fn relative_paths_text_uses_forward_slashes_and_skips_root() {
        let root = path(r"C:\repo");
        let nested = path(r"C:\repo\docs\a.txt");
        let top = path(r"C:\repo\child");
        let text = relative_paths_text(&root, &[nested, root.clone(), top]);
        assert_eq!(text, "child\ndocs/a.txt");
    }

    /// 空目标集合与仅根目标均产生空文本，供调用方跳过剪贴板与反馈。
    #[test]
    fn path_copy_text_is_empty_without_targets() {
        assert_eq!(absolute_paths_text(&[]), "");
        let root = path(r"C:\repo");
        assert_eq!(relative_paths_text(&root, std::slice::from_ref(&root)), "");
    }
}
