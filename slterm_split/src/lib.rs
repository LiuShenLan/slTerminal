//! slTerminal 分屏规则的共享权威实现:布局树、几何切割与拖拽比例曲线。
//!
//! 照上游纯函数实现迁入并改名:切割数学(floor/钳制次序)与拖拽比例曲线
//! (预览钉边/提交量化)以旧壳行为为权威,任何 UI 框架类型都不出现在这里
//! (零生产依赖契约)。
//!
//! 坐标系:屏幕像素、左上原点。`Rect` 是 pane 的真实分配矩形;壳把它换算成
//! 整窗尺寸与四边 padding 属于壳内投影细节,不进合同。

use std::mem;

/// 可见分隔条厚度(逻辑像素;使用处乘以 scale 后取整,至少 1 物理像素)。
pub const DIVIDER_GAP: f32 = 2.0;
/// 分隔条命中扩边(逻辑像素):视觉线很细,抓取目标刻意加宽。
pub const HIT_SLOP: f32 = 8.0;
/// 松手时原始比例越过该边距即关闭被挤压的一侧
/// (`< margin` 关第一个孩子,`> 1 - margin` 关第二个)。
pub const CLOSE_MARGIN: f32 = 0.06;
/// 提交时比例的硬钳制带:任何一侧都不小于总宽的 10%。
pub const RATIO_CLAMP: (f32, f32) = (0.10, 0.90);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitDirection {
    LeftRight,
    TopBottom,
}

/// 屏幕矩形,左上原点。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }

    pub fn center(&self) -> (f32, f32) {
        (self.x + self.w * 0.5, self.y + self.h * 0.5)
    }
}

/// 扣除分隔条后按比例分配轴向长度；首段取整，次段接收余数并按最小单元钳制。
/// 可用长度不足两个最小单元时退化为按比例切分可用长度，保证两段加分隔条不越界。
pub fn split_lengths(total: f32, ratio: f32, divider: f32, minimum: f32) -> (f32, f32) {
    let ratio = if ratio.is_finite() {
        ratio.clamp(0.0, 1.0)
    } else {
        0.5
    };
    let minimum = if minimum.is_finite() {
        minimum.max(0.0)
    } else {
        0.0
    };
    let available = total - divider;
    if !available.is_finite() || available <= 0.0 {
        return (0.0, 0.0);
    }
    if available < 2.0 * minimum {
        let first = (available * ratio).floor().clamp(0.0, available);
        let second = available - first;
        return (first, second);
    }
    let first = (available * ratio)
        .floor()
        .clamp(minimum, available - minimum);
    let second = available - first;
    (first, second)
}

/// 一条分隔条的身份:屏幕矩形 + 所属 Split 节点的树路径
/// (`false` = 第一个孩子,`true` = 第二个),以及该节点铺陈孩子的内容矩形。
#[derive(Debug, Clone)]
pub struct Divider {
    pub rect: Rect,
    pub direction: SplitDirection,
    pub path: Vec<bool>,
    pub viewport: Rect,
}

/// 从树上摘除叶子的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoveOutcome<T> {
    /// 目标不在这棵树上。
    NotFound,
    /// 目标是唯一叶子;调用方应关闭整个 tab。
    WasRoot,
    /// 已摘除且父节点塌缩;焦点应移交给幸存子树的首叶。
    Collapsed(T),
}

/// 分屏布局树:叶子是 pane(泛型 id),内部节点是带比例的二分。
///
/// 叶 ID 唯一与提交比例有限且位于 `(0, 1)` 是布局前提；`split_leaf`
/// 拒绝破坏该前提的输入。公开枚举字段仍可直接构造任意树，调用方自建树
/// 须自行保证前提。
#[derive(Debug, Clone, PartialEq)]
pub enum SplitTree<T> {
    Leaf(T),
    Split {
        direction: SplitDirection,
        /// 第一个孩子的占比(提交值)。
        ratio: f32,
        /// 拖拽中的预览比例;PTY 尺寸跟随提交值直到松手。
        preview_ratio: Option<f32>,
        first: Box<SplitTree<T>>,
        second: Box<SplitTree<T>>,
    },
}

/// 一次几何铺陈的输出:每个 pane 的矩形 + 所有分隔条。
#[derive(Debug, Clone)]
pub struct SplitLayout<T> {
    pub panes: Vec<(T, Rect)>,
    pub dividers: Vec<Divider>,
}

impl<T: Copy + Eq> SplitTree<T> {
    pub fn leaf(id: T) -> Self {
        SplitTree::Leaf(id)
    }

    /// 深度优先收集全部叶子。
    pub fn leaves(&self) -> Vec<T> {
        let mut out = Vec::new();
        self.collect_leaves(&mut out);
        out
    }

    fn collect_leaves(&self, out: &mut Vec<T>) {
        match self {
            SplitTree::Leaf(id) => out.push(*id),
            SplitTree::Split { first, second, .. } => {
                first.collect_leaves(out);
                second.collect_leaves(out);
            }
        }
    }

    /// 最左/最上的叶子。
    pub fn first_leaf(&self) -> T {
        match self {
            SplitTree::Leaf(id) => *id,
            SplitTree::Split { first, .. } => first.first_leaf(),
        }
    }

    pub fn contains(&self, id: T) -> bool {
        match self {
            SplitTree::Leaf(leaf) => *leaf == id,
            SplitTree::Split { first, second, .. } => first.contains(id) || second.contains(id),
        }
    }

    /// 把 `target` 叶子替换成 `[target, new]` 的 Split。找到返回 `true`。
    /// `new` 已存在或比例非有限 `(0, 1)` 时拒绝并保持树不变。
    pub fn split_leaf(&mut self, target: T, new: T, direction: SplitDirection, ratio: f32) -> bool {
        if self.contains(new) || !ratio.is_finite() || ratio <= 0.0 || ratio >= 1.0 {
            return false;
        }
        match self {
            SplitTree::Leaf(id) if *id == target => {
                let old = *id;
                *self = SplitTree::Split {
                    direction,
                    ratio,
                    preview_ratio: None,
                    first: Box::new(SplitTree::Leaf(old)),
                    second: Box::new(SplitTree::Leaf(new)),
                };
                true
            }
            SplitTree::Leaf(_) => false,
            SplitTree::Split { first, second, .. } => {
                first.split_leaf(target, new, direction, ratio)
                    || second.split_leaf(target, new, direction, ratio)
            }
        }
    }

    /// 摘除 `target` 叶子并塌缩其父节点,兄弟子树接管腾出的空间。
    pub fn remove_leaf(&mut self, target: T) -> RemoveOutcome<T> {
        if let SplitTree::Leaf(id) = self {
            return if *id == target {
                RemoveOutcome::WasRoot
            } else {
                RemoveOutcome::NotFound
            };
        }

        if let SplitTree::Split { first, second, .. } = self {
            // 直接孩子命中 → 塌缩为兄弟。占位叶子随 *self 覆盖一起丢弃。
            if matches!(first.as_ref(), SplitTree::Leaf(id) if *id == target) {
                let survivor = mem::replace(second.as_mut(), SplitTree::Leaf(target));
                let focus = survivor.first_leaf();
                *self = survivor;
                return RemoveOutcome::Collapsed(focus);
            }
            if matches!(second.as_ref(), SplitTree::Leaf(id) if *id == target) {
                let survivor = mem::replace(first.as_mut(), SplitTree::Leaf(target));
                let focus = survivor.first_leaf();
                *self = survivor;
                return RemoveOutcome::Collapsed(focus);
            }
            return match first.remove_leaf(target) {
                RemoveOutcome::NotFound => second.remove_leaf(target),
                other => other,
            };
        }

        RemoveOutcome::NotFound
    }

    /// 按根路径寻址节点(`false` = 第一个孩子,`true` = 第二个)。
    pub fn node_mut(&mut self, path: &[bool]) -> Option<&mut SplitTree<T>> {
        let mut node = self;
        for &second in path {
            match node {
                SplitTree::Split {
                    first, second: s, ..
                } => {
                    node = if second { s.as_mut() } else { first.as_mut() };
                }
                SplitTree::Leaf(_) => return None,
            }
        }
        Some(node)
    }

    /// 把树铺陈进 `viewport`:每个叶子得到自己的矩形,每个 Split 产出一条
    /// 分隔条。`use_preview` 时 Split 使用拖拽预览比例(分隔条随指针走),
    /// 否则使用提交比例(pane 内容保持稳定)。
    ///
    /// 切割数学与旧壳逐字一致:可用长度 = 总长 - 分隔条,第一段先 floor
    /// 再双向钳制到"至少一个单元格",第二段吃掉余数。
    pub fn layout(
        &self,
        viewport: Rect,
        cell_w: f32,
        cell_h: f32,
        divider: f32,
        use_preview: bool,
    ) -> SplitLayout<T> {
        let mut out = SplitLayout {
            panes: Vec::new(),
            dividers: Vec::new(),
        };
        let mut path = Vec::new();
        self.collect_rects(
            viewport,
            cell_w,
            cell_h,
            divider,
            use_preview,
            &mut path,
            &mut out,
        );
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn collect_rects(
        &self,
        vp: Rect,
        cell_w: f32,
        cell_h: f32,
        divider: f32,
        use_preview: bool,
        path: &mut Vec<bool>,
        out: &mut SplitLayout<T>,
    ) {
        match self {
            SplitTree::Leaf(id) => out.panes.push((*id, vp)),
            SplitTree::Split {
                direction,
                ratio,
                preview_ratio,
                first,
                second,
                ..
            } => {
                let r = if use_preview {
                    preview_ratio.unwrap_or(*ratio)
                } else {
                    *ratio
                };
                match direction {
                    SplitDirection::LeftRight => {
                        let (first_w, second_w) = split_lengths(vp.w, r, divider, cell_w);
                        out.dividers.push(Divider {
                            rect: Rect::new(vp.x + first_w, vp.y, divider, vp.h),
                            direction: *direction,
                            path: path.clone(),
                            viewport: vp,
                        });
                        path.push(false);
                        first.collect_rects(
                            Rect::new(vp.x, vp.y, first_w, vp.h),
                            cell_w,
                            cell_h,
                            divider,
                            use_preview,
                            path,
                            out,
                        );
                        path.pop();
                        path.push(true);
                        second.collect_rects(
                            Rect::new(vp.x + first_w + divider, vp.y, second_w, vp.h),
                            cell_w,
                            cell_h,
                            divider,
                            use_preview,
                            path,
                            out,
                        );
                        path.pop();
                    }
                    SplitDirection::TopBottom => {
                        let (first_h, second_h) = split_lengths(vp.h, r, divider, cell_h);
                        out.dividers.push(Divider {
                            rect: Rect::new(vp.x, vp.y + first_h, vp.w, divider),
                            direction: *direction,
                            path: path.clone(),
                            viewport: vp,
                        });
                        path.push(false);
                        first.collect_rects(
                            Rect::new(vp.x, vp.y, vp.w, first_h),
                            cell_w,
                            cell_h,
                            divider,
                            use_preview,
                            path,
                            out,
                        );
                        path.pop();
                        path.push(true);
                        second.collect_rects(
                            Rect::new(vp.x, vp.y + first_h + divider, vp.w, second_h),
                            cell_w,
                            cell_h,
                            divider,
                            use_preview,
                            path,
                            out,
                        );
                        path.pop();
                    }
                }
            }
        }
    }
}

/// 原始拖拽比例 → 预览比例:常规带内跟手;关闭区钉死在边缘,让 pane 可见地
/// 塌下去,示意"松手即关"。非有限输入回退到中性比例。
pub fn preview_ratio(raw: f32) -> f32 {
    if !raw.is_finite() {
        return 0.5;
    }
    if raw < CLOSE_MARGIN {
        0.02
    } else if raw > 1.0 - CLOSE_MARGIN {
        0.98
    } else {
        raw.clamp(RATIO_CLAMP.0, RATIO_CLAMP.1)
    }
}

/// 提交比例:吸附到整数个单元格(pane 尺寸与字符网格对齐)再硬钳制。
/// 非有限输入不得逃逸出钳制带。
pub fn commit_ratio(preview: f32, extent: f32, divider: f32, cell: f32) -> f32 {
    let preview = if preview.is_finite() { preview } else { 0.5 };
    let cell = cell.max(1.0);
    let usable = (extent - divider).max(cell);
    let snapped = ((preview * usable) / cell).round() * cell / usable;
    let snapped = if snapped.is_finite() { snapped } else { 0.5 };
    snapped.clamp(RATIO_CLAMP.0, RATIO_CLAMP.1)
}

#[cfg(test)]
mod tree_tests {
    use super::*;

    fn lr(ratio: f32, first: SplitTree<u32>, second: SplitTree<u32>) -> SplitTree<u32> {
        SplitTree::Split {
            direction: SplitDirection::LeftRight,
            ratio,
            preview_ratio: None,
            first: Box::new(first),
            second: Box::new(second),
        }
    }

    fn tb(ratio: f32, first: SplitTree<u32>, second: SplitTree<u32>) -> SplitTree<u32> {
        SplitTree::Split {
            direction: SplitDirection::TopBottom,
            ratio,
            preview_ratio: None,
            first: Box::new(first),
            second: Box::new(second),
        }
    }

    #[test]
    fn split_and_remove_roundtrip() {
        let mut tree = SplitTree::leaf(1u32);
        assert!(tree.split_leaf(1, 2, SplitDirection::LeftRight, 0.5));
        assert!(tree.split_leaf(2, 3, SplitDirection::TopBottom, 0.5));
        assert_eq!(tree.leaves(), vec![1, 2, 3]);
        assert_eq!(tree.first_leaf(), 1);

        // 摘掉 2:其父塌缩,焦点给幸存子树首叶 3。
        assert_eq!(tree.remove_leaf(2), RemoveOutcome::Collapsed(3));
        assert_eq!(tree.leaves(), vec![1, 3]);
        // 不存在的叶子。
        assert_eq!(tree.remove_leaf(99), RemoveOutcome::NotFound);
        // 摘到只剩一个 → WasRoot。
        assert_eq!(tree.remove_leaf(1), RemoveOutcome::Collapsed(3));
        assert_eq!(tree.remove_leaf(3), RemoveOutcome::WasRoot);
    }

    #[test]
    fn node_mut_follows_paths() {
        let mut tree = lr(
            0.5,
            SplitTree::Leaf(1),
            tb(0.5, SplitTree::Leaf(2), SplitTree::Leaf(3)),
        );
        assert!(matches!(tree.node_mut(&[]), Some(SplitTree::Split { .. })));
        assert!(matches!(tree.node_mut(&[false]), Some(SplitTree::Leaf(1))));
        assert!(matches!(
            tree.node_mut(&[true]),
            Some(SplitTree::Split { .. })
        ));
        assert!(matches!(
            tree.node_mut(&[true, false]),
            Some(SplitTree::Leaf(2))
        ));
        assert!(tree.node_mut(&[false, false]).is_none());
    }

    #[test]
    fn split_and_replace_reject_duplicate_leaf_ids() {
        let mut tree = SplitTree::leaf(1u32);
        assert!(tree.split_leaf(1, 2, SplitDirection::LeftRight, 0.5));
        let before = tree.clone();
        assert!(
            !tree.split_leaf(1, 2, SplitDirection::LeftRight, 0.5),
            "已存在叶 ID 不得重复插入"
        );
        assert!(
            !tree.split_leaf(1, 1, SplitDirection::LeftRight, 0.5),
            "新叶 ID 不得复用目标叶"
        );
        assert_eq!(tree, before);
    }

    #[test]
    fn split_rejects_non_finite_and_out_of_domain_ratio() {
        for ratio in [
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            0.0,
            -0.5,
            1.0,
            1.5,
        ] {
            let mut tree = SplitTree::leaf(1u32);
            assert!(
                !tree.split_leaf(1, 2, SplitDirection::LeftRight, ratio),
                "非法比例 {ratio} 不得写入树"
            );
            assert_eq!(tree, SplitTree::leaf(1u32));
        }
        let mut tree = SplitTree::leaf(1u32);
        assert!(tree.split_leaf(1, 2, SplitDirection::LeftRight, 0.5));
    }
}

#[cfg(test)]
mod layout_tests {
    use super::*;

    fn lr(ratio: f32, first: SplitTree<u32>, second: SplitTree<u32>) -> SplitTree<u32> {
        SplitTree::Split {
            direction: SplitDirection::LeftRight,
            ratio,
            preview_ratio: None,
            first: Box::new(first),
            second: Box::new(second),
        }
    }

    fn tb(ratio: f32, first: SplitTree<u32>, second: SplitTree<u32>) -> SplitTree<u32> {
        SplitTree::Split {
            direction: SplitDirection::TopBottom,
            ratio,
            preview_ratio: None,
            first: Box::new(first),
            second: Box::new(second),
        }
    }

    #[test]
    fn layout_splits_left_right_with_floor_and_divider() {
        let tree = lr(0.5, SplitTree::Leaf(1), SplitTree::Leaf(2));
        let out = tree.layout(Rect::new(100.0, 50.0, 803.0, 600.0), 10.0, 20.0, 3.0, false);

        // usable = 800,first = floor(400) = 400,second = 400。
        assert_eq!(out.panes.len(), 2);
        let (_, a) = out.panes[0];
        let (_, b) = out.panes[1];
        assert_eq!((a.x, a.w), (100.0, 400.0));
        assert_eq!((b.x, b.w), (503.0, 400.0));
        assert_eq!(a.h, 600.0);
        // 分隔条在两段之间。
        assert_eq!(out.dividers.len(), 1);
        let d = &out.dividers[0];
        assert_eq!((d.rect.x, d.rect.w), (500.0, 3.0));
        assert!(d.path.is_empty());
    }

    #[test]
    fn layout_clamps_each_side_to_a_cell() {
        // 极端比例:任何一侧都不小于一个单元格。
        let tree = lr(0.001, SplitTree::Leaf(1), SplitTree::Leaf(2));
        let out = tree.layout(Rect::new(0.0, 0.0, 103.0, 100.0), 10.0, 20.0, 3.0, false);
        let (_, a) = out.panes[0];
        assert_eq!(a.w, 10.0);

        let tree = lr(0.999, SplitTree::Leaf(1), SplitTree::Leaf(2));
        let out = tree.layout(Rect::new(0.0, 0.0, 103.0, 100.0), 10.0, 20.0, 3.0, false);
        let (_, b) = out.panes[1];
        assert_eq!(b.w, 10.0);
    }

    #[test]
    fn layout_nested_paths_address_dividers() {
        // [1 | [2 / 3]]
        let tree = lr(
            0.5,
            SplitTree::Leaf(1),
            tb(0.5, SplitTree::Leaf(2), SplitTree::Leaf(3)),
        );
        let out = tree.layout(Rect::new(0.0, 0.0, 1003.0, 600.0), 10.0, 20.0, 3.0, false);
        assert_eq!(out.panes.len(), 3);
        assert_eq!(out.dividers.len(), 2);
        assert!(out.dividers[0].path.is_empty());
        // 嵌套 Split 是根的第二个孩子。
        assert_eq!(out.dividers[1].path, vec![true]);
        assert_eq!(out.dividers[1].direction, SplitDirection::TopBottom);
    }

    #[test]
    fn layout_preview_only_when_asked() {
        let mut tree = lr(0.5, SplitTree::Leaf(1), SplitTree::Leaf(2));
        if let SplitTree::Split { preview_ratio, .. } = &mut tree {
            *preview_ratio = Some(0.25);
        }
        let vp = Rect::new(0.0, 0.0, 803.0, 600.0);
        let committed = tree.layout(vp, 10.0, 20.0, 3.0, false);
        let preview = tree.layout(vp, 10.0, 20.0, 3.0, true);
        assert_eq!(committed.panes[0].1.w, 400.0);
        assert_eq!(preview.panes[0].1.w, 200.0);
    }

    #[test]
    fn layout_keeps_undersized_viewport_inside_bounds() {
        let tree = lr(0.5, SplitTree::Leaf(1), SplitTree::Leaf(2));
        let viewport = Rect::new(0.0, 0.0, 10.0, 100.0);
        let out = tree.layout(viewport, 10.0, 20.0, 3.0, false);
        let (_, first) = out.panes[0];
        let (_, second) = out.panes[1];
        assert_eq!(first.x, 0.0);
        assert_eq!(second.x, first.w + 3.0);
        assert!(second.x + second.w <= viewport.w);
        assert!(out.dividers[0].rect.x + out.dividers[0].rect.w <= viewport.w);

        let vertical = tb(0.5, SplitTree::Leaf(1), SplitTree::Leaf(2));
        let out = vertical.layout(Rect::new(0.0, 0.0, 100.0, 10.0), 10.0, 20.0, 3.0, false);
        let (_, second) = out.panes[1];
        assert!(second.y + second.h <= 10.0);
    }

    #[test]
    fn non_finite_ratio_and_preview_are_sanitized() {
        let tree = lr(f32::NAN, SplitTree::Leaf(1), SplitTree::Leaf(2));
        let out = tree.layout(Rect::new(0.0, 0.0, 803.0, 600.0), 10.0, 20.0, 3.0, false);
        assert!(out.panes.iter().all(|(_, rect)| rect.w.is_finite()));
        assert_eq!(out.panes[0].1.w, 400.0);
        assert_eq!(preview_ratio(f32::NAN), 0.5);
        let committed = commit_ratio(f32::NAN, 803.0, 3.0, 10.0);
        assert!(committed.is_finite());
        assert!((RATIO_CLAMP.0..=RATIO_CLAMP.1).contains(&committed));
    }

    #[test]
    fn preview_curve_pins_close_zone() {
        assert_eq!(preview_ratio(0.03), 0.02);
        assert_eq!(preview_ratio(0.97), 0.98);
        assert_eq!(preview_ratio(0.05), 0.02);
        // 常规带 clamp 到 0.10..0.90。
        assert_eq!(preview_ratio(0.07), 0.10);
        assert_eq!(preview_ratio(0.5), 0.5);
        assert_eq!(preview_ratio(0.93), 0.90);
    }

    #[test]
    fn commit_snaps_to_whole_cells() {
        // usable = 800,cell = 10:0.437 → 349.6px → round 350 → 0.4375。
        let r = commit_ratio(0.437, 803.0, 3.0, 10.0);
        assert!((r - 0.4375).abs() < 1e-6);
        // 钳制带仍然生效。
        assert_eq!(commit_ratio(0.02, 803.0, 3.0, 10.0), 0.10);
        assert_eq!(commit_ratio(0.98, 803.0, 3.0, 10.0), 0.90);
    }

    #[test]
    fn contract_constants_keep_ordering_relationships() {
        const {
            assert!(0.0 < CLOSE_MARGIN);
            assert!(CLOSE_MARGIN < RATIO_CLAMP.0);
            assert!(RATIO_CLAMP.0 < RATIO_CLAMP.1);
            assert!(RATIO_CLAMP.1 < 1.0 - CLOSE_MARGIN);
            assert!(DIVIDER_GAP > 0.0);
            assert!(HIT_SLOP >= 0.0);
        }
        assert!(preview_ratio(0.0) < RATIO_CLAMP.0);
        assert!(preview_ratio(1.0) > RATIO_CLAMP.1);
    }
}
