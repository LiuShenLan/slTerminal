//! 侧栏按钮组织、双槽与可见性的纯状态机。

use std::collections::BTreeMap;
use std::fmt;

use slterm_workspace::SideViewId;

mod dto;
mod recovery;

pub use dto::SidebarDtoError;
pub use recovery::{SidebarRecovery, SidebarRecoveryError, SidebarRecoveryWarning};

/// 侧栏上下槽位。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SideSlot {
    Upper,
    Lower,
}

impl SideSlot {
    pub const ALL: [Self; 2] = [Self::Upper, Self::Lower];

    const fn index(self) -> usize {
        match self {
            Self::Upper => 0,
            Self::Lower => 1,
        }
    }

    const fn id_str(self) -> &'static str {
        match self {
            Self::Upper => "upper",
            Self::Lower => "lower",
        }
    }

    fn from_id_str(text: &str) -> Option<Self> {
        match text {
            "upper" => Some(Self::Upper),
            "lower" => Some(Self::Lower),
            _ => None,
        }
    }
}

/// 按钮在所属组内的确定移动方式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonMovement {
    Up,
    Down,
    Top,
    Bottom,
}

/// 拖拽落点相对目标槽内按钮的插入位置。
///
/// `Before`／`After` 以稳定按钮身份作为锚点，避免源按钮移除后索引偏移；
/// 锚点必须属于目标槽且处于可见状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonPlacement {
    Start,
    End,
    Before(SideViewId),
    After(SideViewId),
}

/// 已移除入口的最后槽位与相邻锚点；恢复时按锚点插回原顺序。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct HiddenButtonAnchor {
    slot: SideSlot,
    after: Option<SideViewId>,
}

/// 一次状态转换产生的实例、焦点与实际可见性效果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SidebarTransition {
    /// 需要新建并恢复状态的视图。
    pub opened: Vec<SideViewId>,
    /// 需要取消私有任务并销毁的视图。
    pub closed: Vec<SideViewId>,
    /// 需要接收焦点的视图。
    pub focus: Option<SideViewId>,
    pub was_visible: bool,
    pub is_visible: bool,
}

impl SidebarTransition {
    pub fn visibility_changed(&self) -> bool {
        self.was_visible != self.is_visible
    }
}

/// 侧栏请求无法应用。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SidebarError {
    HiddenButton,
    InvalidButtonIndex,
    InvalidRatio,
}

impl fmt::Display for SidebarError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::HiddenButton => "侧栏按钮已隐藏",
            Self::InvalidButtonIndex => "侧栏按钮目标索引非法",
            Self::InvalidRatio => "侧栏分割比例不是有限数值",
        })
    }
}

impl std::error::Error for SidebarError {}

/// 应用级侧栏的唯一组织状态；不包含视图运行实例或各视图的私有状态。
///
/// 不变量：每个登记视图恰好出现一次（可见按钮列表或已移除集合）；
/// 打开视图必须属于其按钮所在槽且不可处于已移除状态。
#[derive(Clone, Debug, PartialEq)]
pub struct SidebarState {
    buttons: [Vec<SideViewId>; 2],
    hidden_buttons: BTreeMap<SideViewId, HiddenButtonAnchor>,
    open_views: [Option<SideViewId>; 2],
    visible_intent: bool,
    width: u16,
    ratio: f32,
}

impl Default for SidebarState {
    fn default() -> Self {
        Self {
            buttons: Self::default_buttons(),
            hidden_buttons: BTreeMap::new(),
            open_views: [Some(SideViewId::Nav), None],
            visible_intent: true,
            width: Self::DEFAULT_WIDTH,
            ratio: Self::DEFAULT_RATIO,
        }
    }
}

impl SidebarState {
    pub const MIN_WIDTH: u16 = 160;
    pub const MAX_WIDTH: u16 = 720;
    pub const DEFAULT_WIDTH: u16 = 250;
    pub const MIN_RATIO: f32 = 0.1;
    pub const MAX_RATIO: f32 = 0.9;
    pub const DEFAULT_RATIO: f32 = 0.5;

    pub fn buttons(&self, slot: SideSlot) -> &[SideViewId] {
        &self.buttons[slot.index()]
    }

    /// 按上组到下组的活动栏顺序返回可见按钮。
    pub fn visible_buttons(&self) -> Vec<SideViewId> {
        self.buttons
            .iter()
            .flatten()
            .copied()
            .filter(|view| !self.hidden_buttons.contains_key(view))
            .collect()
    }

    /// 已移除入口按注册顺序返回。
    pub fn hidden_buttons(&self) -> Vec<SideViewId> {
        SideViewId::ALL
            .into_iter()
            .filter(|view| self.hidden_buttons.contains_key(view))
            .collect()
    }

    /// 已移除入口的最后槽位与相邻锚点。
    pub fn hidden_button_anchor(&self, view: SideViewId) -> Option<(SideSlot, Option<SideViewId>)> {
        self.hidden_buttons
            .get(&view)
            .map(|anchor| (anchor.slot, anchor.after))
    }

    /// 可见按钮返回当前槽位；已移除入口返回其最后槽位。
    pub fn button_slot(&self, view: SideViewId) -> SideSlot {
        if let Some(anchor) = self.hidden_buttons.get(&view) {
            return anchor.slot;
        }
        SideSlot::ALL
            .into_iter()
            .find(|slot| self.buttons[slot.index()].contains(&view))
            .expect("封闭侧栏视图必须在按钮注册表中")
    }

    pub fn button_is_visible(&self, view: SideViewId) -> bool {
        !self.hidden_buttons.contains_key(&view)
    }

    pub fn open_view(&self, slot: SideSlot) -> Option<SideViewId> {
        self.open_views[slot.index()]
    }

    pub fn open_slot(&self, view: SideViewId) -> Option<SideSlot> {
        SideSlot::ALL
            .into_iter()
            .find(|slot| self.open_views[slot.index()] == Some(view))
    }

    /// 用户是否希望显示侧栏；两槽皆空时该意图与实际可见性分离。
    pub const fn visible_intent(&self) -> bool {
        self.visible_intent
    }

    pub fn is_visible(&self) -> bool {
        self.visible_intent && self.open_views.iter().any(Option::is_some)
    }

    pub const fn width(&self) -> u16 {
        self.width
    }

    pub const fn ratio(&self) -> f32 {
        self.ratio
    }

    /// 鼠标只激活可见按钮；已打开且实际可见的视图再次点击即关闭。
    pub fn click_button(&mut self, view: SideViewId) -> Result<SidebarTransition, SidebarError> {
        if !self.button_is_visible(view) {
            return Err(SidebarError::HiddenButton);
        }
        let was_visible = self.is_visible();
        let mut opened = Vec::new();
        let mut closed = Vec::new();
        let mut focus = None;
        if self.open_slot(view).is_some() && was_visible {
            self.clear_open_view(view);
            closed.push(view);
        } else {
            if self.open_slot(view).is_none() {
                if let Some(replaced) = self.open_in_button_slot(view) {
                    closed.push(replaced);
                }
                opened.push(view);
            }
            self.visible_intent = true;
            focus = Some(view);
        }
        Ok(self.transition_with(was_visible, opened, closed, focus))
    }

    /// 快捷键可恢复已移除入口，并按现有打开规则处理视图。
    pub fn activate_shortcut(&mut self, view: SideViewId, focused: bool) -> SidebarTransition {
        let was_visible = self.is_visible();
        self.restore_button(view);
        let mut opened = Vec::new();
        let mut closed = Vec::new();
        let mut focus = None;
        if self.open_slot(view).is_none() {
            if let Some(replaced) = self.open_in_button_slot(view) {
                closed.push(replaced);
            }
            opened.push(view);
            self.visible_intent = true;
            focus = Some(view);
        } else if !was_visible {
            self.visible_intent = true;
            focus = Some(view);
        } else if !focused {
            focus = Some(view);
        } else {
            self.clear_open_view(view);
            closed.push(view);
        }
        self.transition_with(was_visible, opened, closed, focus)
    }

    /// 显式隐藏保留实例；空槽显示时优先导航树，其次活动栏首个可见按钮。
    pub fn toggle_sidebar(&mut self) -> SidebarTransition {
        let was_visible = self.is_visible();
        let mut opened = Vec::new();
        if was_visible {
            self.visible_intent = false;
        } else {
            self.visible_intent = true;
            if self.open_views.iter().all(Option::is_none) {
                let fallback = if self.button_is_visible(SideViewId::Nav) {
                    Some(SideViewId::Nav)
                } else {
                    self.visible_buttons().first().copied()
                };
                if let Some(view) = fallback {
                    let replaced = self.open_in_button_slot(view);
                    debug_assert_eq!(replaced, None);
                    opened.push(view);
                }
            }
        }
        self.transition_with(was_visible, opened, Vec::new(), None)
    }

    /// 关闭只清理对应槽位，不改变用户的显示意图。
    pub fn close_view(&mut self, view: SideViewId) -> SidebarTransition {
        let was_visible = self.is_visible();
        let closed = if self.clear_open_view(view) {
            vec![view]
        } else {
            Vec::new()
        };
        self.transition_with(was_visible, Vec::new(), closed, None)
    }

    /// 恢复全部已移除入口；不打开、不关闭任何视图。
    ///
    /// 同锚点的多个入口按注册顺序连续插回：首锚点依次占槽首，邻居锚点
    /// 依次排在邻居之后，避免全部移除后恢复成逆序。
    pub fn restore_hidden_buttons(&mut self) -> SidebarTransition {
        let was_visible = self.is_visible();
        let mut pending = self.hidden_buttons();
        loop {
            let mut progressed = false;
            let mut deferred = Vec::new();
            let mut next_index: BTreeMap<(SideSlot, Option<SideViewId>), usize> = BTreeMap::new();
            for view in pending {
                let anchor = self.hidden_buttons[&view];
                let base = match anchor.after {
                    None => Some((anchor.slot, 0)),
                    Some(after) if after != view => self.buttons[anchor.slot.index()]
                        .iter()
                        .position(|candidate| *candidate == after)
                        .map(|index| (anchor.slot, index + 1)),
                    Some(_) => None,
                };
                match base {
                    Some((slot, base_index)) => {
                        let key = (slot, anchor.after);
                        let index = next_index
                            .get(&key)
                            .map_or(base_index, |previous| previous + 1);
                        self.hidden_buttons.remove(&view);
                        let list = &mut self.buttons[slot.index()];
                        list.insert(index.min(list.len()), view);
                        next_index.insert(key, index);
                        progressed = true;
                    }
                    None => deferred.push(view),
                }
            }
            if deferred.is_empty() {
                break;
            }
            if !progressed {
                // 锚点邻居被移出原槽或没有可解析的插入点：回退描述符默认槽末位。
                for view in deferred {
                    self.hidden_buttons.remove(&view);
                    let slot = Self::default_button_slot(view);
                    let index = self.buttons[slot.index()].len();
                    self.buttons[slot.index()].insert(index, view);
                }
                break;
            }
            pending = deferred;
        }
        self.transition(was_visible)
    }

    pub fn has_hidden_buttons(&self) -> bool {
        !self.hidden_buttons.is_empty()
    }

    /// 从活动栏移除入口同时关闭其打开视图；恢复入口不打开视图。
    pub fn set_button_hidden(&mut self, view: SideViewId, hidden: bool) -> SidebarTransition {
        let was_visible = self.is_visible();
        if hidden {
            if self.hidden_buttons.contains_key(&view) {
                return self.transition(was_visible);
            }
            let slot = self.button_slot(view);
            let list = &mut self.buttons[slot.index()];
            let index = list
                .iter()
                .position(|candidate| *candidate == view)
                .expect("按钮必须属于其所在组");
            let after = index.checked_sub(1).map(|previous| list[previous]);
            list.remove(index);
            self.hidden_buttons
                .insert(view, HiddenButtonAnchor { slot, after });
            let closed = if self.clear_open_view(view) {
                vec![view]
            } else {
                Vec::new()
            };
            self.transition_with(was_visible, Vec::new(), closed, None)
        } else {
            if !self.restore_button(view) {
                return self.transition(was_visible);
            }
            self.transition(was_visible)
        }
    }

    /// 同组排序只改变按钮顺序。
    pub fn reorder_button(&mut self, view: SideViewId, movement: ButtonMovement) {
        assert!(self.button_is_visible(view), "已移除入口不能参与活动栏排序");
        let slot = self.button_slot(view);
        let group = &mut self.buttons[slot.index()];
        let index = group
            .iter()
            .position(|candidate| *candidate == view)
            .expect("按钮必须属于其所在组");
        let target = match movement {
            ButtonMovement::Up => index.saturating_sub(1),
            ButtonMovement::Down => (index + 1).min(group.len() - 1),
            ButtonMovement::Top => 0,
            ButtonMovement::Bottom => group.len() - 1,
        };
        let button = group.remove(index);
        group.insert(target, button);
    }

    /// 跨组移动使用目标锚点；已打开视图迁往目标槽，
    /// 目标槽非空时收起源视图并保持目标视图。
    pub fn move_button_to_slot(
        &mut self,
        view: SideViewId,
        target: SideSlot,
        placement: ButtonPlacement,
    ) -> Result<SidebarTransition, SidebarError> {
        self.place_button(view, target, placement, false)
    }

    /// 拖拽落点：移动按钮；目标槽为空、侧栏可见且视图未打开时可打开视图形成双槽分栏。
    ///
    /// 跨槽矩阵：目标槽为空且源视图已打开时迁移视图；目标槽非空且源视图已打开时
    /// 经 `closed` 收起源视图；目标槽非空时目标视图保持。
    pub fn place_button(
        &mut self,
        view: SideViewId,
        target: SideSlot,
        placement: ButtonPlacement,
        open_if_empty: bool,
    ) -> Result<SidebarTransition, SidebarError> {
        if !self.button_is_visible(view) {
            return Err(SidebarError::HiddenButton);
        }
        let source = self.button_slot(view);
        let source_index = self.buttons[source.index()]
            .iter()
            .position(|candidate| *candidate == view)
            .expect("按钮必须属于其所在组");
        let target_len = self.buttons[target.index()].len();
        let anchor_index = |anchor: SideViewId| -> Result<usize, SidebarError> {
            if !self.button_is_visible(anchor) {
                return Err(SidebarError::InvalidButtonIndex);
            }
            let position = self.buttons[target.index()]
                .iter()
                .position(|candidate| *candidate == anchor)
                .ok_or(SidebarError::InvalidButtonIndex)?;
            // 锚点以移除源之后的列表为基准。
            if source == target && position > source_index {
                Ok(position - 1)
            } else {
                Ok(position)
            }
        };
        let insertion = match placement {
            ButtonPlacement::Start => 0,
            ButtonPlacement::End => {
                if source == target {
                    target_len - 1
                } else {
                    target_len
                }
            }
            ButtonPlacement::Before(anchor) => {
                if anchor == view {
                    if source == target {
                        source_index
                    } else {
                        return Err(SidebarError::InvalidButtonIndex);
                    }
                } else {
                    anchor_index(anchor)?
                }
            }
            ButtonPlacement::After(anchor) => {
                if anchor == view {
                    if source == target {
                        source_index
                    } else {
                        return Err(SidebarError::InvalidButtonIndex);
                    }
                } else {
                    anchor_index(anchor)? + 1
                }
            }
        };

        let was_visible = self.is_visible();
        if source == target && insertion == source_index {
            // 拖回原位置：保持全部组织事实不变。
            return Ok(self.transition(was_visible));
        }
        if source != target && insertion > target_len {
            return Err(SidebarError::InvalidButtonIndex);
        }

        let open_source = self.open_slot(view);
        let target_was_empty = self.open_view(target).is_none();
        let button = self.buttons[source.index()].remove(source_index);
        self.buttons[target.index()].insert(insertion, button);

        let mut opened = Vec::new();
        let mut closed = Vec::new();
        let mut focus = None;
        if source != target {
            match open_source {
                Some(_) => {
                    debug_assert_eq!(open_source, Some(source));
                    self.open_views[source.index()] = None;
                    if target_was_empty {
                        self.open_views[target.index()] = Some(view);
                    } else {
                        closed.push(view);
                    }
                }
                None => {
                    if open_if_empty && target_was_empty && was_visible {
                        debug_assert!(self.open_view(target).is_none());
                        self.open_views[target.index()] = Some(view);
                        opened.push(view);
                        focus = Some(view);
                    }
                }
            }
        }
        let transition = self.transition_with(was_visible, opened, closed, focus);
        debug_assert!(self.invariants_hold());
        Ok(transition)
    }

    /// 仅恢复各组内注册顺序，保留分组、显隐和打开视图。
    pub fn reset_button_order(&mut self) {
        for group in &mut self.buttons {
            group.sort_by_key(|view| Self::registration_index(*view));
        }
    }

    /// 恢复按钮默认值；打开视图按注册顺序只保留一个，其余走关闭效果。
    pub fn restore_default_buttons(&mut self) -> SidebarTransition {
        let was_visible = self.is_visible();
        let keep = SideViewId::ALL
            .into_iter()
            .find(|view| self.open_slot(*view).is_some());
        let closed = SideViewId::ALL
            .into_iter()
            .filter(|view| Some(*view) != keep && self.open_slot(*view).is_some())
            .collect();
        self.buttons = Self::default_buttons();
        self.hidden_buttons.clear();
        self.open_views = [keep, None];
        self.transition_with(was_visible, Vec::new(), closed, None)
    }

    pub fn set_width(&mut self, width: u32) {
        self.width = width.clamp(u32::from(Self::MIN_WIDTH), u32::from(Self::MAX_WIDTH)) as u16;
    }

    pub fn adjust_width(&mut self, delta: i32) {
        let width = i64::from(self.width) + i64::from(delta);
        self.width = width.clamp(i64::from(Self::MIN_WIDTH), i64::from(Self::MAX_WIDTH)) as u16;
    }

    pub fn reset_width(&mut self) {
        self.width = Self::DEFAULT_WIDTH;
    }

    pub fn set_ratio(&mut self, ratio: f32) -> Result<(), SidebarError> {
        if !ratio.is_finite() {
            return Err(SidebarError::InvalidRatio);
        }
        self.ratio = ratio.clamp(Self::MIN_RATIO, Self::MAX_RATIO);
        Ok(())
    }

    pub fn adjust_ratio(&mut self, delta: f32) -> Result<(), SidebarError> {
        self.set_ratio(self.ratio + delta)
    }

    pub fn reset_ratio(&mut self) {
        self.ratio = Self::DEFAULT_RATIO;
    }

    fn from_persisted_parts(
        buttons: [Vec<SideViewId>; 2],
        hidden_buttons: BTreeMap<SideViewId, HiddenButtonAnchor>,
        open_views: [Option<SideViewId>; 2],
        visible_intent: bool,
        width: u16,
        ratio: f32,
    ) -> Option<Self> {
        if !(Self::MIN_WIDTH..=Self::MAX_WIDTH).contains(&width)
            || !ratio.is_finite()
            || !(Self::MIN_RATIO..=Self::MAX_RATIO).contains(&ratio)
        {
            return None;
        }
        let state = Self {
            buttons,
            hidden_buttons,
            open_views,
            visible_intent,
            width,
            ratio,
        };
        state.invariants_hold().then_some(state)
    }

    /// 组织不变量；规范编码与每次组织转换共用同一判定。
    fn invariants_hold(&self) -> bool {
        let mut registered = std::collections::BTreeSet::new();
        for slot in SideSlot::ALL {
            let list = &self.buttons[slot.index()];
            for view in list {
                if !registered.insert(*view) || self.hidden_buttons.contains_key(view) {
                    return false;
                }
            }
            if let Some(view) = self.open_views[slot.index()]
                && (!list.contains(&view) || self.hidden_buttons.contains_key(&view))
            {
                return false;
            }
        }
        for view in self.hidden_buttons.keys() {
            if !registered.insert(*view) || !SideViewId::ALL.contains(view) {
                return false;
            }
            if let Some(anchor) = self.hidden_buttons.get(view)
                && anchor.after == Some(*view)
            {
                return false;
            }
        }
        registered.len() == SideViewId::ALL.len()
    }

    /// 单条恢复入口：按锚点插回；锚点不可解析时回退默认槽末位。
    fn restore_button(&mut self, view: SideViewId) -> bool {
        let Some(anchor) = self.hidden_buttons.remove(&view) else {
            return false;
        };
        let insertion = match anchor.after {
            None => Some((anchor.slot, 0)),
            Some(after) if after != view => self.buttons[anchor.slot.index()]
                .iter()
                .position(|candidate| *candidate == after)
                .map(|index| (anchor.slot, index + 1)),
            Some(_) => None,
        };
        let (slot, index) = insertion.unwrap_or_else(|| {
            let slot = Self::default_button_slot(view);
            (slot, self.buttons[slot.index()].len())
        });
        self.buttons[slot.index()].insert(index, view);
        true
    }

    fn clear_open_view(&mut self, view: SideViewId) -> bool {
        if let Some(slot) = self.open_slot(view) {
            self.open_views[slot.index()] = None;
            true
        } else {
            false
        }
    }

    fn open_in_button_slot(&mut self, view: SideViewId) -> Option<SideViewId> {
        debug_assert!(self.open_slot(view).is_none());
        let slot = self.button_slot(view);
        self.open_views[slot.index()].replace(view)
    }

    fn default_buttons() -> [Vec<SideViewId>; 2] {
        let mut buttons: [Vec<SideViewId>; 2] = Default::default();
        for view in SideViewId::ALL {
            buttons[Self::default_button_slot(view).index()].push(view);
        }
        buttons
    }

    fn default_button_slot(view: SideViewId) -> SideSlot {
        match view {
            SideViewId::Nav
            | SideViewId::AgentHistory
            | SideViewId::Explorer
            | SideViewId::Commit
            | SideViewId::AgentFiles => SideSlot::Upper,
        }
    }

    fn registration_index(view: SideViewId) -> usize {
        SideViewId::ALL
            .iter()
            .position(|candidate| *candidate == view)
            .expect("侧栏视图必须有注册顺序")
    }

    fn transition(&self, was_visible: bool) -> SidebarTransition {
        self.transition_with(was_visible, Vec::new(), Vec::new(), None)
    }

    fn transition_with(
        &self,
        was_visible: bool,
        opened: Vec<SideViewId>,
        closed: Vec<SideViewId>,
        focus: Option<SideViewId>,
    ) -> SidebarTransition {
        SidebarTransition {
            opened,
            closed,
            focus,
            was_visible,
            is_visible: self.is_visible(),
        }
    }
}
