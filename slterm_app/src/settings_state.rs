//! 设置运行值与唯一写队列：项目 Settings 与无项目浮层共享同一状态。
//!
//! 运行值与磁盘值分开：写失败保留生效值、待写集合与失败标记，由后续
//! 修改或显式重试继续；关闭任一订阅视图不取消全局待写。Hooks 草稿不走
//! 本队列（草稿归 `ai_hook::draft_host`）。

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use slterm_settings::json::Value;
use slterm_settings::{RawSettings, RuntimeSettings, keys};
use slterm_workspace::{
    ViewKey, ViewKeyKind, ViewState, ViewStateDecodeError, ViewStateError, ViewStateRegistry,
    ViewStateSchema,
};

use crate::persistence::workspace_writer::WorkspaceWriterClient;

/// 设置页状态条保存行的严重度；渲染据此选择语义色。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SaveStatusLevel {
    Saving,
    Saved,
    Failed,
}

/// 保存行级别：失败优先，其次进行中（含未写待写项），最后已保存。
pub(crate) fn save_status_level(
    persist_failed: bool,
    saving: bool,
    pending: usize,
    has_saved: bool,
) -> Option<SaveStatusLevel> {
    if persist_failed {
        Some(SaveStatusLevel::Failed)
    } else if saving || pending > 0 {
        Some(SaveStatusLevel::Saving)
    } else if has_saved {
        Some(SaveStatusLevel::Saved)
    } else {
        None
    }
}

/// 状态条条目语气色：危险事实、中性进行中与成功确认分级。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum StatusTone {
    Info,
    Success,
    Danger,
}

/// 设置页状态条一行：文案与语义色级别的唯一配对。
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SettingsStatusLine {
    pub(crate) text: String,
    pub(crate) tone: StatusTone,
}

/// 启动读取设置时需要用户可见的降级事实。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SettingsLoadWarning {
    /// 主文件损坏，已从备份或默认值恢复；原文件已隔离保留。
    Corrupted,
    /// 文件由更高版本写入；当前使用默认值且写通道拒绝覆盖。
    UnsupportedVersion(u64),
    /// 权限／IO 读取失败；当前运行使用默认值。
    ReadFailed,
}

/// 启动读取状态；独立全局避免第二次读盘丢失损坏／高版本事实。
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct SettingsLoadState {
    pub(crate) warning: Option<SettingsLoadWarning>,
}

impl gpui::Global for SettingsLoadState {}

/// 设置页的封闭页面集合；Hooks 页只经有 CLI 编辑能力的宿主提供。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SettingsPageId {
    Shortcuts,
    BackgroundTasks,
    Appearance,
    Terminal,
    Application,
    PlanBalance,
    About,
    AgentBasic,
    Hooks,
}

/// 导航分组：全局页在前，Agent 页按 CLI 分节在后。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SettingsPageGroup {
    Global,
    Agent,
}

impl SettingsPageId {
    pub(crate) const ALL: [Self; 9] = [
        Self::Shortcuts,
        Self::BackgroundTasks,
        Self::Appearance,
        Self::Terminal,
        Self::Application,
        Self::PlanBalance,
        Self::About,
        Self::AgentBasic,
        Self::Hooks,
    ];

    pub(crate) const fn group(self) -> SettingsPageGroup {
        match self {
            Self::Shortcuts
            | Self::BackgroundTasks
            | Self::Appearance
            | Self::Terminal
            | Self::Application
            | Self::PlanBalance
            | Self::About => SettingsPageGroup::Global,
            Self::AgentBasic | Self::Hooks => SettingsPageGroup::Agent,
        }
    }

    /// 稳定选择器与测试锚；只表达页面身份，不是持久格式。
    pub(crate) const fn slug(self) -> &'static str {
        match self {
            Self::Shortcuts => "shortcuts",
            Self::BackgroundTasks => "background-tasks",
            Self::Appearance => "appearance",
            Self::Terminal => "terminal",
            Self::Application => "application",
            Self::PlanBalance => "plan-balance",
            Self::About => "about",
            Self::AgentBasic => "agent-basic",
            Self::Hooks => "hooks",
        }
    }

    /// 页面标题只经 typed i18n 查询，不拼接英文枚举名。
    pub(crate) const fn message(self) -> crate::i18n::Message {
        use crate::i18n::Message;
        match self {
            Self::Shortcuts => Message::SettingsSidebarShortcuts,
            Self::BackgroundTasks => Message::SettingsSidebarBackgroundTasks,
            Self::Appearance => Message::SettingsSidebarAppearance,
            Self::Terminal => Message::SettingsSidebarTerminal,
            Self::Application => Message::SettingsSidebarApplication,
            Self::PlanBalance => Message::SettingsSidebarPlanBalance,
            Self::About => Message::SettingsSidebarAbout,
            Self::AgentBasic => Message::SettingsSidebarAgentBasic,
            Self::Hooks => Message::SettingsSidebarHooks,
        }
    }
}

/// 导航过滤：大小写不敏感匹配页面标题与分组名；空查询返回全部页面。
pub(crate) fn filter_settings_pages(
    query: &str,
    language: crate::i18n::UiLanguage,
) -> Vec<SettingsPageId> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return SettingsPageId::ALL.to_vec();
    }
    SettingsPageId::ALL
        .into_iter()
        .filter(|page| {
            let title = language.text(page.message()).to_lowercase();
            let group = language
                .text(match page.group() {
                    SettingsPageGroup::Global => crate::i18n::Message::SettingsSidebarGroupGlobal,
                    SettingsPageGroup::Agent => crate::i18n::Message::SettingsSidebarGroupAgents,
                })
                .to_lowercase();
            title.contains(&needle) || group.contains(&needle)
        })
        .collect()
}

/// 设置页仅持久化选中页与声明式页内参数；搜索、录制、临时错误、
/// 普通输入草稿以及 Hooks 层级／GUI 模式都是瞬态，不进入本 DTO。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SettingsViewState {
    selected_page: SettingsPageId,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    declared_page_params: BTreeMap<String, String>,
}

impl SettingsViewState {
    pub(crate) fn new(selected_page: SettingsPageId) -> Self {
        Self {
            selected_page,
            declared_page_params: BTreeMap::new(),
        }
    }

    pub(crate) fn selected_page(&self) -> SettingsPageId {
        self.selected_page
    }

    pub(crate) fn declared_page_params(&self) -> &BTreeMap<String, String> {
        &self.declared_page_params
    }

    pub(crate) fn with_page_param(mut self, key: &str, value: &str) -> Self {
        self.declared_page_params
            .insert(key.to_owned(), value.to_owned());
        self
    }

    /// 失效选中页回退到宿主第一个可用页并报告回退；不得创建空白页。
    pub(crate) fn restore(
        selected_page: SettingsPageId,
        declared_page_params: BTreeMap<String, String>,
        available: &[SettingsPageId],
    ) -> (Self, bool) {
        if available.contains(&selected_page) {
            return (
                Self {
                    selected_page,
                    declared_page_params,
                },
                false,
            );
        }
        let fallback = available
            .first()
            .copied()
            .unwrap_or(SettingsPageId::Appearance);
        (
            Self {
                selected_page: fallback,
                declared_page_params,
            },
            true,
        )
    }

    pub(crate) fn to_view_state(
        &self,
        view_key: &ViewKey,
        registry: &ViewStateRegistry,
    ) -> Result<ViewState, ViewStateError> {
        let value = serde_json::to_value(self).map_err(|_| ViewStateError::Encode)?;
        ViewState::new(view_key, value, registry)
    }
}

/// Settings 面板与无项目浮层各自按完整 ViewKey 解码同一 DTO。
pub(crate) fn settings_view_state_schemas() -> Vec<ViewStateSchema> {
    [ViewKeyKind::Settings, ViewKeyKind::AppSettingsOverlay]
        .map(|kind| ViewStateSchema::new(kind, decode_settings_view_state))
        .into_iter()
        .collect()
}

/// Settings 面板的 ViewState 通道：同 ViewKey 关闭重开与重启恢复共用一份状态。
#[derive(Clone)]
pub(crate) struct SettingsViewStateStore {
    registry: Arc<ViewStateRegistry>,
    writer: Option<WorkspaceWriterClient>,
    restored: Rc<RefCell<Vec<(ViewKey, SettingsViewState)>>>,
}

impl SettingsViewStateStore {
    pub(crate) fn new(
        registry: Arc<ViewStateRegistry>,
        writer: Option<WorkspaceWriterClient>,
    ) -> Self {
        Self {
            registry,
            writer,
            restored: Rc::default(),
        }
    }

    pub(crate) fn restore(&self, key: ViewKey, state: SettingsViewState) {
        self.insert(key, state);
    }

    pub(crate) fn state(&self, key: &ViewKey) -> Option<SettingsViewState> {
        self.restored
            .borrow()
            .iter()
            .find(|(existing, _)| existing == key)
            .map(|(_, state)| state.clone())
    }

    fn insert(&self, key: ViewKey, state: SettingsViewState) {
        let mut restored = self.restored.borrow_mut();
        if let Some((_, existing)) = restored.iter_mut().find(|(existing, _)| *existing == key) {
            *existing = state;
        } else {
            restored.push((key, state));
        }
    }

    /// 显式切页才写盘；写失败保留内存状态供后续重试，不回滚当前选择。
    pub(crate) fn checkpoint(&self, key: &ViewKey, state: SettingsViewState) {
        self.insert(key.clone(), state.clone());
        let Ok(view_state) = state.to_view_state(key, &self.registry) else {
            log::warn!("设置页状态编码失败，保留内存状态");
            return;
        };
        if let Some(writer) = &self.writer
            && let Err(error) = writer.save_view_state(key, &view_state)
        {
            log::warn!("设置页状态写请求失败: {error}");
        }
    }
}

fn decode_settings_view_state(
    key: &ViewKey,
    text: &str,
) -> Result<serde_json::Value, ViewStateDecodeError> {
    use ViewStateDecodeError::Invalid;

    match key {
        ViewKey::Settings { .. } | ViewKey::AppSettingsOverlay => {}
        _ => return Err(Invalid),
    }
    let mut value: serde_json::Value = serde_json::from_str(text).map_err(|_| Invalid)?;
    // 旧记录可能带有已移除的导航折叠字段；忽略它们，折叠状态为瞬态。
    if let Some(object) = value.as_object_mut() {
        object.remove("global_group_collapsed");
        object.remove("agent_group_collapsed");
    }
    let state: SettingsViewState = serde_json::from_value(value).map_err(|_| Invalid)?;
    serde_json::to_value(state).map_err(|_| Invalid)
}

/// 自动保存延迟：停止编辑满 2 秒后落盘。
pub(crate) const AUTO_SAVE_DELAY: Duration = Duration::from_secs(2);

/// 全局设置运行值与唯一待写队列；由 AppRoot 持有，视图只持订阅身份。
pub(crate) struct SettingsStore {
    values: RawSettings,
    pending: BTreeMap<String, Value>,
    last_edit: Option<Instant>,
    persist_failed: bool,
    /// 后台写盘在途标记：同一时刻只允许一批，避免前台重复启动任务。
    in_flight: bool,
    /// 本次运行至少成功落盘过一次；状态条据此显示「已保存」。
    saved_once: bool,
    subscribers: BTreeSet<u64>,
    next_subscriber: u64,
    /// 写批次代次：导入确认/采纳推进它，使更早派发的自动保存批次在锁内跳过。
    write_generation: Arc<AtomicU64>,
    /// 每个字段的最新意图修订号；路径检查等迟到回执据此丢弃。
    field_revisions: BTreeMap<String, u64>,
    next_field_revision: u64,
}

impl SettingsStore {
    pub(crate) fn new(values: RawSettings) -> Self {
        Self {
            values,
            pending: BTreeMap::new(),
            last_edit: None,
            persist_failed: false,
            in_flight: false,
            saved_once: false,
            subscribers: BTreeSet::new(),
            next_subscriber: 0,
            write_generation: Arc::new(AtomicU64::new(1)),
            field_revisions: BTreeMap::new(),
            next_field_revision: 0,
        }
    }

    pub(crate) fn write_generation(&self) -> u64 {
        self.write_generation.load(Ordering::SeqCst)
    }

    pub(crate) fn generation_handle(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.write_generation)
    }

    pub(crate) fn field_revision(&self, key: &str) -> u64 {
        self.field_revisions.get(key).copied().unwrap_or(0)
    }

    fn bump_field_revisions(&mut self, keys: impl IntoIterator<Item = String>) {
        for key in keys {
            self.next_field_revision = self.next_field_revision.wrapping_add(1);
            self.field_revisions.insert(key, self.next_field_revision);
        }
    }

    /// 导入确认时推进代次：此前派发的自动保存批次不得覆盖导入结果。
    pub(crate) fn invalidate_write_batches(&mut self) {
        self.write_generation.fetch_add(1, Ordering::SeqCst);
    }

    /// 当前生效值：待写修改已经生效，不等待落盘。
    pub(crate) fn runtime(&self) -> RuntimeSettings {
        RuntimeSettings::from_raw(&self.values)
    }

    /// 重读成功后接收磁盘值：本次运行的待写编辑仍按原顺序覆盖磁盘值，
    /// 不因重试丢失尚未落盘的修改。
    pub(crate) fn adopt_loaded(&mut self, loaded: RawSettings) {
        let mut values = loaded;
        for (key, value) in &self.pending {
            values = values.with_updates(&[(key.as_str(), value.clone())]);
        }
        let changed = self
            .values
            .keys()
            .chain(values.keys())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .filter(|key| values.persisted_value(key) != self.values.persisted_value(key))
            .map(str::to_owned)
            .collect::<Vec<_>>();
        self.values = values;
        self.bump_field_revisions(changed);
    }

    pub(crate) fn values(&self) -> &RawSettings {
        &self.values
    }

    /// 导入写盘成功后采纳（无并发编辑基线）：以当前修订号为基线覆盖并清待写。
    pub(crate) fn adopt_imported(&mut self, updates: &[(&'static str, Value)]) {
        let baseline = updates
            .iter()
            .map(|(key, _)| (*key, self.field_revision(key)))
            .collect::<Vec<_>>();
        self.adopt_imported_with_baseline(updates, &baseline);
    }

    /// 导入确认时记录每键修订号；写盘期间发生新编辑的键保留运行值与待写，
    /// 失败标记仅在无剩余待写时清除。
    pub(crate) fn adopt_imported_with_baseline(
        &mut self,
        updates: &[(&'static str, Value)],
        baseline: &[(&'static str, u64)],
    ) {
        let mut applied = Vec::new();
        for (key, value) in updates {
            let baseline_revision = baseline
                .iter()
                .find(|(baseline_key, _)| baseline_key == key)
                .map(|(_, revision)| *revision)
                .unwrap_or_else(|| self.field_revision(key));
            if self.field_revision(key) != baseline_revision {
                // 写盘期间该字段出现更新的意图：磁盘导入值不得覆盖运行值/待写。
                continue;
            }
            applied.push((*key, value.clone()));
            self.pending.remove(*key);
        }
        if !applied.is_empty() {
            let pairs = applied
                .iter()
                .map(|(key, value)| (*key, value.clone()))
                .collect::<Vec<_>>();
            self.values = self.values.with_updates(&pairs);
        }
        self.bump_field_revisions(updates.iter().map(|(key, _)| (*key).to_owned()));
        // 导入写盘成功即成为最新事实：此前任何在途批次均视为陈旧。
        self.write_generation.fetch_add(1, Ordering::SeqCst);
        self.saved_once = true;
        if self.pending.is_empty() {
            self.persist_failed = false;
            self.last_edit = None;
        }
    }

    /// 自动保存字段：立即生效并进入待写；未知键或非法值拒绝（控件只来自注册表）。
    pub(crate) fn set_auto(&mut self, key: &'static str, value: Value, now: Instant) -> bool {
        if !slterm_settings::update_is_valid(key, &value) {
            return false;
        }
        self.values = self.values.with_updates(&[(key, value.clone())]);
        self.pending.insert(key.to_owned(), value);
        self.last_edit = Some(now);
        self.bump_field_revisions([key.to_owned()]);
        true
    }

    /// 清除可选字段：写入 Null 表示回到缺省，立即生效并进入待写。
    pub(crate) fn clear_auto(&mut self, key: &'static str, now: Instant) -> bool {
        if keys::lookup(key).is_none() {
            return false;
        }
        self.values = self.values.with_updates(&[(key, Value::Null)]);
        self.pending.insert(key.to_owned(), Value::Null);
        self.last_edit = Some(now);
        self.bump_field_revisions([key.to_owned()]);
        true
    }

    /// 显式动作（导入、恢复默认、后台任务）：立即写入，不等去抖。
    pub(crate) fn save_explicit(
        &mut self,
        updates: &[(&str, Value)],
        now: Instant,
        write: impl FnOnce(&[(&str, Value)]) -> io::Result<()>,
    ) -> io::Result<()> {
        for (key, value) in updates {
            if !slterm_settings::update_is_valid(key, value) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "设置键或值不在合法域内",
                ));
            }
        }
        self.values = self.values.with_updates(updates);
        for (key, value) in updates {
            self.pending.insert((*key).to_owned(), value.clone());
        }
        self.bump_field_revisions(updates.iter().map(|(key, _)| (*key).to_owned()));
        self.flush(now, write)
    }

    /// 显式字段（授权开关）：只入队并立即到期，真实写盘仍走后台批量。
    pub(crate) fn queue_explicit(&mut self, updates: &[(&str, Value)], now: Instant) -> bool {
        if updates
            .iter()
            .any(|(key, value)| !slterm_settings::update_is_valid(key, value))
        {
            return false;
        }
        self.values = self.values.with_updates(updates);
        for (key, value) in updates {
            self.pending.insert((*key).to_owned(), value.clone());
        }
        // 立即到期等价于「满足去抖窗口」，仍由下一节拍的后台写盘接管。
        self.last_edit = Some(now.checked_sub(AUTO_SAVE_DELAY).unwrap_or(now));
        self.bump_field_revisions(updates.iter().map(|(key, _)| (*key).to_owned()));
        true
    }

    /// 后台写盘批次入口：到期且无在途时返回待写快照；不清空 pending。
    pub(crate) fn begin_save(&mut self, now: Instant) -> Option<Vec<(String, Value)>> {
        if self.in_flight || self.pending.is_empty() {
            return None;
        }
        let last_edit = self.last_edit?;
        if now.saturating_duration_since(last_edit) < AUTO_SAVE_DELAY {
            return None;
        }
        self.in_flight = true;
        Some(
            self.pending
                .iter()
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect(),
        )
    }

    /// 任务注册失败时撤销在途标记，使同一批快照可在下一节拍重试。
    pub(crate) fn abort_save(&mut self) {
        self.in_flight = false;
    }

    /// 结算后台写盘：成功只清除与写入值一致的待写项，较新编辑保留；
    /// 失败保留全部并从 `now` 起退避一个延迟窗口。
    pub(crate) fn finish_save(
        &mut self,
        written: &[(String, Value)],
        result: io::Result<()>,
        now: Instant,
    ) {
        self.in_flight = false;
        match result {
            Ok(()) => {
                for (key, value) in written {
                    if self
                        .pending
                        .get(key)
                        .is_some_and(|current| current == value)
                    {
                        self.pending.remove(key);
                    }
                }
                self.persist_failed = false;
                self.saved_once = true;
                if self.pending.is_empty() {
                    self.last_edit = None;
                }
            }
            Err(_) => {
                self.persist_failed = true;
                self.last_edit = Some(now);
            }
        }
    }

    /// 保存失败后的显式重试：同一待写批次立即重新到期；失败标记保留到成功回执。
    pub(crate) fn retry_pending(&mut self, now: Instant) {
        if self.pending.is_empty() || self.in_flight {
            return;
        }
        self.last_edit = Some(now.checked_sub(AUTO_SAVE_DELAY).unwrap_or(now));
    }

    /// 后台批次是否在途：设置页状态条据此显示保存中。
    pub(crate) fn is_saving(&self) -> bool {
        self.in_flight
    }

    /// 本次运行是否已有成功落盘；失败不伪造已保存。
    pub(crate) fn has_saved(&self) -> bool {
        self.saved_once && !self.persist_failed
    }

    /// 自动保存时机：距最后一次编辑满 [`AUTO_SAVE_DELAY`] 且有可写项。
    /// 返回是否实际执行了一次写入。
    pub(crate) fn tick(
        &mut self,
        now: Instant,
        write: impl FnOnce(&[(&str, Value)]) -> io::Result<()>,
    ) -> io::Result<bool> {
        let Some(last_edit) = self.last_edit else {
            return Ok(false);
        };
        if now.saturating_duration_since(last_edit) < AUTO_SAVE_DELAY {
            return Ok(false);
        }
        if self.pending.is_empty() {
            return Ok(false);
        }
        self.flush(now, write)?;
        Ok(true)
    }

    /// 写失败保留生效值与待写集合，并标记「本次运行生效、重启可能丢失」。
    fn flush(
        &mut self,
        _now: Instant,
        write: impl FnOnce(&[(&str, Value)]) -> io::Result<()>,
    ) -> io::Result<()> {
        let entries = self
            .pending
            .iter()
            .map(|(key, value)| (key.as_str(), value.clone()))
            .collect::<Vec<_>>();
        match write(&entries) {
            Ok(()) => {
                self.pending.clear();
                self.persist_failed = false;
                self.last_edit = None;
                Ok(())
            }
            Err(error) => {
                self.persist_failed = true;
                Err(error)
            }
        }
    }

    pub(crate) fn pending_len(&self) -> usize {
        self.pending.len()
    }

    pub(crate) fn persist_failed(&self) -> bool {
        self.persist_failed
    }

    /// 视图订阅身份；关闭视图只退订，不影响全局待写集合。
    pub(crate) fn subscribe(&mut self) -> u64 {
        self.next_subscriber += 1;
        let id = self.next_subscriber;
        self.subscribers.insert(id);
        id
    }

    pub(crate) fn unsubscribe(&mut self, id: u64) {
        self.subscribers.remove(&id);
    }

    pub(crate) fn subscriber_count(&self) -> usize {
        self.subscribers.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    fn store() -> SettingsStore {
        SettingsStore::new(RawSettings::default())
    }

    type RecordedWrites = Rc<RefCell<Vec<Vec<(String, Value)>>>>;
    type WriteProbe = (
        RecordedWrites,
        Box<dyn Fn(&[(&str, Value)]) -> io::Result<()>>,
    );

    fn record_writes() -> WriteProbe {
        let writes: RecordedWrites = Rc::new(RefCell::new(Vec::new()));
        let captured = Rc::clone(&writes);
        let write = move |entries: &[(&str, Value)]| {
            captured.borrow_mut().push(
                entries
                    .iter()
                    .map(|(key, value)| ((*key).to_owned(), value.clone()))
                    .collect(),
            );
            Ok(())
        };
        (writes, Box::new(write))
    }

    /// 状态条保存行：失败优先，其次进行中，最后已保存；三者互斥。
    #[test]
    fn save_status_level_maps_failure_progress_and_success() {
        assert_eq!(
            save_status_level(true, false, 0, true),
            Some(SaveStatusLevel::Failed),
            "失败必须压过已保存事实"
        );
        assert_eq!(
            save_status_level(false, true, 0, false),
            Some(SaveStatusLevel::Saving),
            "在途批次显示保存中"
        );
        assert_eq!(
            save_status_level(false, false, 2, true),
            Some(SaveStatusLevel::Saving),
            "未写待写项仍属保存中"
        );
        assert_eq!(
            save_status_level(false, false, 0, true),
            Some(SaveStatusLevel::Saved),
            "全部落盘且无失败才显示已保存"
        );
        assert_eq!(save_status_level(false, false, 0, false), None);
    }

    /// 退休 custom_theme 不覆盖当前内置主题；切换主题只改 appearance.theme。
    #[test]
    fn builtin_theme_selection_ignores_retired_custom_theme() {
        let mut store = SettingsStore::new(RawSettings::from_json_bytes(
            br#"{"appearance":{"theme":"Linear","custom_theme":"my-night"}}"#,
        ));
        assert_eq!(store.runtime().theme, slterm_settings::ThemeName::Linear);
        let now = Instant::now();
        assert!(store.set_auto("theme", Value::String("Nord".to_owned()), now));
        assert_eq!(store.runtime().theme, slterm_settings::ThemeName::Nord);
        assert_eq!(
            store.values().value("theme"),
            Some("Nord"),
            "内置主题选择必须生效"
        );
    }

    /// 重读设置不丢本轮尚未落盘的编辑：磁盘值先铺底，待写覆盖其上。
    #[test]
    fn adopting_loaded_settings_preserves_pending_edits() {
        let mut store = SettingsStore::new(RawSettings::default());
        let now = Instant::now();
        assert!(store.set_auto("font_size", Value::Number(20.0), now));
        store.adopt_loaded(RawSettings::from_json_bytes(
            br#"{"appearance":{"font_size":12,"theme":"Nord"}}"#,
        ));
        assert_eq!(store.runtime().theme, slterm_settings::ThemeName::Nord);
        assert_eq!(
            store.runtime().font_size_px,
            Some(20.0),
            "待写编辑必须覆盖重读的磁盘值"
        );
        assert_eq!(store.pending_len(), 1);
    }

    /// 后台写盘：在途不重复启动；写入期间的新编辑保留；失败退避后重试。
    #[test]
    fn settings_async_save_keeps_newer_edits_and_backs_off_on_failure() {
        let mut store = store();
        let t0 = Instant::now();
        assert!(store.set_auto("theme", Value::String("Nord".to_owned()), t0));
        assert!(
            store
                .begin_save(t0 + Duration::from_millis(1_999))
                .is_none(),
            "未满 2 秒不得开始写盘"
        );
        let batch = store
            .begin_save(t0 + AUTO_SAVE_DELAY)
            .expect("到期必须返回待写快照");
        assert_eq!(
            batch,
            vec![("theme".to_owned(), Value::String("Nord".to_owned()))]
        );
        assert!(
            store
                .begin_save(t0 + Duration::from_millis(2_100))
                .is_none(),
            "在途写盘不得重复启动"
        );

        // 写入在途期间的新编辑必须保留，且旧快照成功不得清掉新值。
        assert!(store.set_auto(
            "theme",
            Value::String("MintDark".to_owned()),
            t0 + Duration::from_millis(2_050)
        ));
        store.finish_save(&batch, Ok(()), t0 + Duration::from_millis(2_100));
        assert_eq!(store.pending_len(), 1, "较新编辑必须保留");
        let retried = store
            .begin_save(t0 + Duration::from_millis(4_100))
            .expect("新值到期后重试");
        assert_eq!(
            retried,
            vec![("theme".to_owned(), Value::String("MintDark".to_owned()))]
        );

        store.finish_save(
            &retried,
            Err(io::Error::other("disk full")),
            t0 + Duration::from_millis(4_100),
        );
        assert!(store.persist_failed());
        assert_eq!(store.pending_len(), 1, "失败保留待写");
        assert!(
            store
                .begin_save(t0 + Duration::from_millis(5_000))
                .is_none(),
            "失败后按同一延迟退避"
        );
        let recovered = store
            .begin_save(t0 + Duration::from_millis(6_200))
            .expect("退避到期必须重试");
        store.finish_save(&recovered, Ok(()), t0 + Duration::from_millis(6_200));
        assert!(!store.persist_failed());
        assert_eq!(store.pending_len(), 0);
    }

    /// 显式重试把失败批次立即重新到期，失败标记保留到成功回执。
    #[test]
    fn retry_pending_makes_the_failed_batch_due_again() {
        let mut store = store();
        let t0 = Instant::now();
        assert!(store.set_auto("theme", Value::String("Nord".to_owned()), t0));
        let batch = store
            .begin_save(t0 + AUTO_SAVE_DELAY)
            .expect("到期必须返回待写快照");
        store.finish_save(
            &batch,
            Err(io::Error::other("disk full")),
            t0 + AUTO_SAVE_DELAY,
        );
        assert!(
            store
                .begin_save(t0 + Duration::from_millis(2_100))
                .is_none(),
            "失败后必须处于退避窗口"
        );
        store.retry_pending(t0 + Duration::from_millis(2_100));
        assert!(store.persist_failed(), "重试未成功前不得清除失败标记");
        let retried = store
            .begin_save(t0 + Duration::from_millis(2_100))
            .expect("显式重试必须让同一批次立即到期");
        assert_eq!(retried, batch);
        store.finish_save(&retried, Ok(()), t0 + Duration::from_millis(2_100));
        assert!(!store.persist_failed());
        assert_eq!(store.pending_len(), 0);
    }

    /// 旧自动保存批次在导入推进代次后必须在锁内跳过，不得覆盖导入值。
    #[test]
    fn stale_auto_batch_cannot_overwrite_imported_value() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("settings.json");
        let mut store = store();
        let t0 = Instant::now();
        assert!(store.set_auto("theme", Value::String("Nord".to_owned()), t0));
        let batch = store
            .begin_save(t0 + AUTO_SAVE_DELAY)
            .expect("到期自动保存批次");
        let old_generation = store.write_generation();
        let generation = store.generation_handle();
        store.invalidate_write_batches();
        crate::settings_store::save_settings_blocking_at(
            &path,
            &[("theme", Value::String("MintDark".to_owned()))],
        )
        .unwrap();
        store.adopt_imported(&[("theme", Value::String("MintDark".to_owned()))]);
        let pairs: Vec<(&str, Value)> = batch
            .iter()
            .map(|(key, value)| (key.as_str(), value.clone()))
            .collect();
        let outcome = crate::settings_store::save_settings_blocking_if_current_at(
            &path,
            &pairs,
            &generation,
            old_generation,
        )
        .unwrap();
        assert_eq!(
            outcome,
            crate::settings_store::GuardedSaveOutcome::SkippedStale
        );
        assert_eq!(
            crate::settings_store::load_settings_at(&path)
                .unwrap()
                .data
                .value("theme"),
            Some("MintDark")
        );
        assert_eq!(store.values().value("theme"), Some("MintDark"));
        store.abort_save();

        // 当前代次批次仍可正常写入。
        assert!(store.set_auto("font_size", Value::Number(18.0), t0));
        let current = store
            .begin_save(t0 + AUTO_SAVE_DELAY)
            .expect("当前批次必须可写");
        let current_generation = store.write_generation();
        let current_pairs: Vec<(&str, Value)> = current
            .iter()
            .map(|(key, value)| (key.as_str(), value.clone()))
            .collect();
        let outcome = crate::settings_store::save_settings_blocking_if_current_at(
            &path,
            &current_pairs,
            &store.generation_handle(),
            current_generation,
        )
        .unwrap();
        assert_eq!(outcome, crate::settings_store::GuardedSaveOutcome::Saved);
        assert_eq!(
            crate::settings_store::load_settings_at(&path)
                .unwrap()
                .data
                .f32("font_size"),
            Some(18.0)
        );
    }

    /// 关闭前的设置冲刷不等去抖窗口：立即到期并落盘清除待写。
    #[test]
    fn pending_settings_flush_writes_before_auto_delay() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("settings.json");
        let mut store = store();
        let t0 = Instant::now();
        assert!(store.set_auto("theme", Value::String("Nord".to_owned()), t0));
        assert!(store.begin_save(t0).is_none(), "未到窗口不得自动开始");
        store.retry_pending(t0);
        let batch = store.begin_save(t0).expect("关闭冲刷必须立即到期");
        let pairs: Vec<(&str, Value)> = batch
            .iter()
            .map(|(key, value)| (key.as_str(), value.clone()))
            .collect();
        let result = crate::settings_store::save_settings_blocking_at(&path, &pairs);
        store.finish_save(&batch, result, t0);
        assert_eq!(store.pending_len(), 0);
        assert!(!store.persist_failed());
        assert_eq!(
            crate::settings_store::load_settings_at(&path)
                .unwrap()
                .data
                .value("theme"),
            Some("Nord")
        );
    }

    /// 显式字段（授权开关）只入队并立即到期，未知键拒绝。
    #[test]
    fn settings_explicit_fields_queue_immediately_and_reject_unknown_keys() {
        let mut store = store();
        let t0 = Instant::now();
        assert!(!store.queue_explicit(&[("not_a_key", Value::Bool(true))], t0));
        assert!(
            store.queue_explicit(&[("slterm_ai_hooks", Value::Bool(true))], t0),
            "全局授权键必须可入队"
        );
        let batch = store.begin_save(t0).expect("显式字段必须立即到期");
        assert_eq!(
            batch,
            vec![("slterm_ai_hooks".to_owned(), Value::Bool(true))]
        );
        store.finish_save(&batch, Ok(()), t0 + Duration::from_millis(2_100));
        assert_eq!(store.pending_len(), 0);
    }

    /// 两个视图的修改进入同一队列；关闭一个视图不取消全局待写。
    #[test]
    fn settings_single_queue_across_views() {
        let mut store = store();
        let view_a = store.subscribe();
        let _view_b = store.subscribe();
        let t0 = Instant::now();
        assert!(store.set_auto("font_size", Value::Number(14.0), t0));
        assert!(store.set_auto("theme", Value::String("Nord".to_owned()), t0));
        assert_eq!(store.pending_len(), 2, "两个视图的修改必须共享同一队列");

        store.unsubscribe(view_a);
        assert_eq!(store.subscriber_count(), 1);
        assert_eq!(store.pending_len(), 2, "关闭视图不得取消全局待写");

        assert!(
            !store
                .tick(t0 + Duration::from_millis(1_999), |_| {
                    panic!("未满 2 秒不得自动保存")
                })
                .unwrap(),
            "未满 2 秒不得自动保存"
        );
        let (writes, write) = record_writes();
        assert!(
            store
                .tick(t0 + Duration::from_millis(2_000), write)
                .unwrap(),
            "满 2 秒后必须自动保存"
        );
        assert_eq!(writes.borrow()[0].len(), 2);
        assert_eq!(store.pending_len(), 0);
    }

    /// 两个视图读取同一生效值；写失败保留生效值与待写，重试成功才清除。
    #[test]
    fn settings_views_share_global_queue() {
        let mut store = store();
        let _a = store.subscribe();
        let _b = store.subscribe();
        let t0 = Instant::now();
        assert!(store.set_auto("font_size", Value::Number(16.0), t0));
        assert_eq!(store.runtime().font_size_px, Some(16.0), "运行值立即生效");

        let error = store
            .tick(t0 + AUTO_SAVE_DELAY, |_| Err(io::Error::other("disk full")))
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Other);
        assert!(store.persist_failed(), "写失败必须可见");
        assert_eq!(store.pending_len(), 1, "写失败必须保留待写");
        assert_eq!(
            store.runtime().font_size_px,
            Some(16.0),
            "写失败保留本次运行生效值"
        );

        let (writes, write) = record_writes();
        assert!(store.tick(t0 + AUTO_SAVE_DELAY, write).unwrap());
        assert!(!store.persist_failed());
        assert_eq!(store.pending_len(), 0);
        assert_eq!(writes.borrow()[0][0].0, "font_size");
    }

    /// 显式动作立即写入；未知键零写入。
    #[test]
    fn settings_explicit_actions_write_immediately() {
        let mut store = store();
        let (writes, write) = record_writes();
        store
            .save_explicit(
                &[("theme", Value::String("Nord".to_owned()))],
                Instant::now(),
                write,
            )
            .unwrap();
        assert_eq!(writes.borrow().len(), 1);
        assert_eq!(store.pending_len(), 0);

        let error = store
            .save_explicit(
                &[("not_a_setting", Value::Bool(true))],
                Instant::now(),
                |_| panic!("未知键不得进入写通道"),
            )
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

    /// 选中页按完整 ViewKey 恢复；瞬态字段拒绝，失效页回退并报告。
    #[test]
    fn settings_page_view_state_restore() {
        use slterm_workspace::{ViewKey, ViewKeyKind, ViewState, ViewStateRegistry};
        use std::collections::BTreeSet;
        use std::str::FromStr as _;

        let registry = ViewStateRegistry::new(&settings_view_state_schemas()).unwrap();
        let project =
            slterm_workspace::ProjectId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a").unwrap();
        let project_key = ViewKey::Settings {
            project_id: project,
        };
        let state =
            SettingsViewState::new(SettingsPageId::Terminal).with_page_param("focus", "terminal");
        let project_state = state.to_view_state(&project_key, &registry).unwrap();
        let overlay_state = state
            .to_view_state(&ViewKey::AppSettingsOverlay, &registry)
            .unwrap();
        assert_ne!(
            project_state.to_canonical_json().unwrap(),
            overlay_state.to_canonical_json().unwrap(),
            "项目 Settings 与浮层按完整 ViewKey 独立存取"
        );

        let persisted = project_state
            .state()
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect::<BTreeSet<_>>();
        assert_eq!(
            persisted,
            BTreeSet::from([
                "declared_page_params".to_owned(),
                "selected_page".to_owned()
            ]),
            "搜索、录制、折叠分组与普通输入等瞬态不得进入持久状态"
        );

        let text = project_state.to_canonical_json().unwrap();
        let restored = ViewState::from_canonical_json(&text, &project_key, &registry).unwrap();
        assert_eq!(restored.kind(), ViewKeyKind::Settings);
        assert_eq!(restored.state(), project_state.state());

        let mut envelope: serde_json::Value = serde_json::from_str(&text).unwrap();
        envelope["state"]["search"] = serde_json::json!("transient");
        let bad = serde_json::to_string(&envelope).unwrap();
        assert!(
            ViewState::from_canonical_json(&bad, &project_key, &registry).is_err(),
            "未登记瞬态字段必须拒绝"
        );

        let (restored, fell_back) = SettingsViewState::restore(
            SettingsPageId::Hooks,
            BTreeMap::new(),
            &[SettingsPageId::Appearance, SettingsPageId::Terminal],
        );
        assert_eq!(restored.selected_page(), SettingsPageId::Appearance);
        assert!(fell_back, "失效选中页必须回退到首个可用页");
        let (restored, fell_back) = SettingsViewState::restore(
            SettingsPageId::Terminal,
            BTreeMap::new(),
            &[SettingsPageId::Appearance, SettingsPageId::Terminal],
        );
        assert_eq!(restored.selected_page(), SettingsPageId::Terminal);
        assert!(!fell_back);
    }

    /// 读侧分流：缺失无警示、单字段非法只回退自身、损坏隔离并标记。
    #[test]
    fn settings_damage_classification() {
        use crate::settings_store::{load_settings_at, save_settings_blocking_at};

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let missing = load_settings_at(&path).unwrap();
        assert!(!missing.corrupted, "缺失文件不得标记损坏");
        assert_eq!(RuntimeSettings::from_raw(&missing.data).font_size_px, None);

        save_settings_blocking_at(
            &path,
            &[
                ("font_size", Value::Number(15.0)),
                ("theme", Value::String("Nord".to_owned())),
            ],
        )
        .unwrap();
        std::fs::write(
            &path,
            br#"{"appearance":{"font_size":"not-a-number","theme":"Nord"}}"#,
        )
        .unwrap();
        let single = load_settings_at(&path).unwrap();
        assert!(!single.corrupted, "单字段非法不是文件损坏");
        let runtime = RuntimeSettings::from_raw(&single.data);
        assert_eq!(runtime.font_size_px, None, "非法字段只回退自身");
        assert_eq!(
            runtime.theme,
            slterm_settings::ThemeName::Nord,
            "其他字段保留"
        );

        std::fs::write(&path, b"{broken").unwrap();
        let corrupt = load_settings_at(&path).unwrap();
        assert!(corrupt.corrupted, "损坏文件必须标记并隔离");
        assert!(
            std::fs::read_dir(directory.path())
                .unwrap()
                .filter_map(Result::ok)
                .any(|entry| entry.file_name().to_string_lossy().contains("corrupted")),
            "损坏原件必须保留为诊断材料"
        );
    }

    /// 套餐余量页归全局组，可被「套餐」「余量」命中并原样持久化。
    #[test]
    fn plan_balance_page_is_global_filterable_and_persisted() {
        assert_eq!(
            SettingsPageId::PlanBalance.group(),
            SettingsPageGroup::Global
        );
        let zh = crate::i18n::UiLanguage::ZhCn;
        for query in ["套餐", "余量"] {
            assert!(
                filter_settings_pages(query, zh).contains(&SettingsPageId::PlanBalance),
                "导航过滤「{query}」必须命中套餐余量页"
            );
        }
        let encoded = serde_json::to_value(SettingsViewState::new(SettingsPageId::PlanBalance))
            .expect("设置页状态必须可序列化");
        assert_eq!(encoded["selected_page"], serde_json::json!("plan_balance"));
        let restored: SettingsViewState =
            serde_json::from_value(encoded).expect("设置页状态必须可恢复");
        assert_eq!(restored.selected_page(), SettingsPageId::PlanBalance);
    }

    /// 「关于」页归属全局组，紧随套餐余量，并可经本地化标题过滤。
    #[test]
    fn about_page_is_global_and_follows_plan_balance() {
        assert_eq!(SettingsPageId::About.group(), SettingsPageGroup::Global);
        let plan = SettingsPageId::ALL
            .iter()
            .position(|page| *page == SettingsPageId::PlanBalance)
            .expect("套餐余量页必须存在");
        let about = SettingsPageId::ALL
            .iter()
            .position(|page| *page == SettingsPageId::About)
            .expect("关于页必须存在");
        assert_eq!(about, plan + 1, "关于页必须紧随套餐余量");
        let zh = crate::i18n::UiLanguage::ZhCn;
        let en = crate::i18n::UiLanguage::EnUs;
        assert!(
            filter_settings_pages("关于", zh).contains(&SettingsPageId::About),
            "中文标题必须可被「关于」命中"
        );
        assert!(
            filter_settings_pages("about", en).contains(&SettingsPageId::About),
            "英文标题必须可被「about」命中"
        );
    }

    /// 折叠分组是瞬态：DTO 不含折叠字段，旧记录带旧字段时忽略并恢复选中页。
    #[test]
    fn collapsed_groups_are_transient_and_legacy_fields_are_ignored() {
        let state = SettingsViewState::new(SettingsPageId::Appearance);
        let encoded = serde_json::to_value(&state).expect("设置页状态必须可序列化");
        let object = encoded.as_object().unwrap();
        assert!(!object.contains_key("global_group_collapsed"));
        assert!(!object.contains_key("agent_group_collapsed"));
        let mut legacy = encoded.clone();
        legacy.as_object_mut().unwrap().insert(
            "global_group_collapsed".to_owned(),
            serde_json::Value::Bool(true),
        );
        let key = ViewKey::AppSettingsOverlay;
        let value = decode_settings_view_state(&key, &legacy.to_string());
        assert!(value.is_ok(), "旧记录携带折叠字段也必须可解码: {value:?}");
    }

    /// 导入采纳不得覆盖写盘期间的新编辑，也不得清除无关失败标记。
    #[test]
    fn import_adoption_preserves_concurrent_edits_and_failure_state() {
        let mut current = store();
        let t0 = Instant::now();
        // 导入确认时基线：旧编辑已入队；随后写盘期间用户改为另一值。
        assert!(current.set_auto("theme", Value::String("Nord".to_owned()), t0));
        let baseline = [("theme", current.field_revision("theme"))];
        assert!(current.set_auto("theme", Value::String("MintDark".to_owned()), t0));
        // 另一字段写失败留下 persist_failed。
        assert!(current.set_auto("font_size", Value::Number(18.0), t0));
        let batch = current
            .begin_save(t0 + AUTO_SAVE_DELAY)
            .expect("待写批次必须到期");
        current.finish_save(
            &batch,
            Err(io::Error::other("disk full")),
            t0 + AUTO_SAVE_DELAY,
        );
        assert!(current.persist_failed());
        let theme_revision = current.field_revision("theme");

        current.adopt_imported_with_baseline(
            &[("theme", Value::String("Nord".to_owned()))],
            &baseline,
        );

        assert_eq!(
            current.values().value("theme"),
            Some("MintDark"),
            "写盘期间的新编辑不得被导入值覆盖"
        );
        assert_eq!(
            current.pending_len(),
            2,
            "theme 新编辑与 font_size 失败项都必须保留"
        );
        assert!(current.persist_failed(), "无关键失败不得因导入成功被清除");
        assert!(current.field_revision("theme") > theme_revision);

        // 无剩余待写时，导入成功可清除失败标记并清除同值待写项。
        let mut clean = store();
        assert!(clean.set_auto("theme", Value::String("Nord".to_owned()), t0));
        clean.adopt_imported(&[("theme", Value::String("Nord".to_owned()))]);
        assert_eq!(clean.pending_len(), 0);
        assert!(!clean.persist_failed());
        assert_eq!(clean.values().value("theme"), Some("Nord"));
    }

    /// 任意字段入口更新都会推进该字段修订号；无关字段不联动。
    #[test]
    fn field_revisions_track_each_intent_change() {
        let mut store = store();
        let t0 = Instant::now();
        let initial = store.field_revision("shell");
        assert!(store.set_auto("theme", Value::String("Nord".to_owned()), t0));
        assert_eq!(store.field_revision("shell"), initial);
        assert!(store.set_auto("shell", Value::String("C:/fake-pwsh.exe".to_owned()), t0));
        let after_set = store.field_revision("shell");
        assert!(after_set > initial);
        assert!(store.clear_auto("shell", t0));
        assert!(store.field_revision("shell") > after_set);
        let before_import = store.field_revision("shell");
        store.adopt_imported(&[("shell", Value::String("C:/imported.exe".to_owned()))]);
        assert!(store.field_revision("shell") > before_import);
        let before_queue = store.field_revision("shell");
        assert!(store.queue_explicit(&[("shell", Value::String("C:/queued.exe".to_owned()))], t0));
        assert!(store.field_revision("shell") > before_queue);
    }
}
