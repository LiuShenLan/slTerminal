//! SideView 私有 ViewState 的精确 schema。

use std::collections::BTreeSet;
use std::fmt;
use std::str::FromStr;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value, json};
use slterm_settings::AgentRootId;
use slterm_workspace::{
    InvalidViewState, ProjectId, SideViewId, ViewKey, ViewKeyKind, ViewState, ViewStateDecodeError,
    ViewStateError, ViewStateRegistry, ViewStateSchema,
};

/// 注册按完整 SideView ViewKey 分派的私有状态解码器。
pub fn side_view_state_schema() -> ViewStateSchema {
    ViewStateSchema::new(ViewKeyKind::SideView, decode_side_view_state)
        .with_repair(repair_side_view_state)
}

/// SideView 运行态与持久状态共用的强类型事实。
#[derive(Clone, Debug)]
pub enum SideViewState {
    Nav(NavigationState),
    AgentHistory(AgentHistoryState),
    Explorer(ExplorerState),
    Commit(CommitState),
    AgentFiles(AgentFilesState),
}

impl SideViewState {
    pub fn new(id: SideViewId) -> Self {
        match id {
            SideViewId::Nav => Self::Nav(NavigationState::default()),
            SideViewId::AgentHistory => Self::AgentHistory(AgentHistoryState::default()),
            SideViewId::Explorer => Self::Explorer(ExplorerState::default()),
            SideViewId::Commit => Self::Commit(CommitState::default()),
            SideViewId::AgentFiles => Self::AgentFiles(AgentFilesState::default()),
        }
    }

    pub const fn id(&self) -> SideViewId {
        match self {
            Self::Nav(_) => SideViewId::Nav,
            Self::AgentHistory(_) => SideViewId::AgentHistory,
            Self::Explorer(_) => SideViewId::Explorer,
            Self::Commit(_) => SideViewId::Commit,
            Self::AgentFiles(_) => SideViewId::AgentFiles,
        }
    }

    /// 编码只经已注册 schema，禁止绕过精确字段校验。
    pub fn to_view_state(&self, registry: &ViewStateRegistry) -> Result<ViewState, ViewStateError> {
        let value = match self {
            Self::Nav(state) => serde_json::to_value(state),
            Self::AgentHistory(state) => serde_json::to_value(state),
            Self::Explorer(state) => serde_json::to_value(state),
            Self::Commit(state) => serde_json::to_value(state),
            Self::AgentFiles(state) => serde_json::to_value(state),
        }
        .map_err(|_| ViewStateError::Encode)?;
        ViewState::new(
            &ViewKey::SideView {
                side_view_id: self.id(),
            },
            value,
            registry,
        )
    }

    /// 已恢复的 ViewState 转回强类型运行态，并校验视图身份。
    pub fn from_view_state(id: SideViewId, state: ViewState) -> Result<Self, InvalidViewState> {
        let key = ViewKey::SideView { side_view_id: id };
        state.scope(&key).map_err(|_| InvalidViewState)?;
        let value = state.into_state();
        let raw = serde_json::to_string(&value).map_err(|_| InvalidViewState)?;
        let value = decode_side_view_state(&key, &raw).map_err(|_| InvalidViewState)?;
        match id {
            SideViewId::Nav => serde_json::from_value(value).map(Self::Nav),
            SideViewId::AgentHistory => serde_json::from_value(value).map(Self::AgentHistory),
            SideViewId::Explorer => serde_json::from_value(value).map(Self::Explorer),
            SideViewId::Commit => serde_json::from_value(value).map(Self::Commit),
            SideViewId::AgentFiles => serde_json::from_value(value).map(Self::AgentFiles),
        }
        .map_err(|_| InvalidViewState)
    }

    /// 删除指定项目分区；无项目分区的视图与缺失身份均返回未变化。
    pub fn remove_project(&mut self, project_id: ProjectId) -> bool {
        match self {
            Self::Nav(state) => {
                let previous = state.projects.len();
                state
                    .projects
                    .retain(|project| project.project_id != project_id);
                state.projects.len() != previous
            }
            Self::AgentHistory(state) => {
                let previous = state.projects.len();
                state
                    .projects
                    .retain(|project| project.project_id != project_id);
                state.projects.len() != previous
            }
            Self::Explorer(state) => {
                let previous = state.projects.len();
                state
                    .projects
                    .retain(|project| project.project_id != project_id);
                state.projects.len() != previous
            }
            Self::Commit(_) | Self::AgentFiles(_) => false,
        }
    }

    /// 删除指定 AgentRoot 分区，并清除仍指向该根的当前行。
    pub fn remove_agent_root(&mut self, agent_root_id: AgentRootId) -> bool {
        let Self::AgentFiles(state) = self else {
            return false;
        };
        let previous = state.roots.len();
        state
            .roots
            .retain(|root| root.agent_root_id != agent_root_id);
        let removed = state.roots.len() != previous;
        if removed
            && state
                .current_row
                .as_ref()
                .is_some_and(|current| current.agent_root_id == agent_root_id)
        {
            state.current_row = None;
        }
        removed
    }
}

fn decode_side_view_state(key: &ViewKey, text: &str) -> Result<Value, ViewStateDecodeError> {
    let ViewKey::SideView { side_view_id } = key else {
        return Err(ViewStateDecodeError::Invalid);
    };
    match side_view_id {
        SideViewId::Nav => decode::<NavigationState>(text),
        SideViewId::AgentHistory => decode_agent_history_state(text),
        SideViewId::Explorer => decode::<ExplorerState>(text),
        SideViewId::Commit => decode::<CommitState>(text),
        SideViewId::AgentFiles => decode_agent_files_state(text),
    }
}

fn decode<T>(text: &str) -> Result<Value, ViewStateDecodeError>
where
    T: DeserializeOwned + Normalize + Serialize,
{
    let mut state: T = serde_json::from_str(text).map_err(|_| ViewStateDecodeError::Invalid)?;
    state
        .normalize()
        .map_err(|_| ViewStateDecodeError::Invalid)?;
    serde_json::to_value(state).map_err(|_| ViewStateDecodeError::Invalid)
}

/// 按 schema 可表达的最小修复：移除未知字段、丢弃非法/重复分区、归一滚动值。
fn repair_side_view_state(key: &ViewKey, text: &str) -> Result<Value, ViewStateDecodeError> {
    let ViewKey::SideView { side_view_id } = key else {
        return Err(ViewStateDecodeError::Invalid);
    };
    let value: Value = serde_json::from_str(text).map_err(|_| ViewStateDecodeError::Invalid)?;
    let object = value.as_object().ok_or(ViewStateDecodeError::Invalid)?;
    match side_view_id {
        SideViewId::Nav => Ok(repair_nav(object)),
        SideViewId::AgentHistory => repair_agent_history(object),
        SideViewId::Explorer => Ok(repair_explorer(object)),
        SideViewId::Commit => Ok(repair_commit(object)),
        SideViewId::AgentFiles => Err(ViewStateDecodeError::Invalid),
    }
}

fn repair_nav(object: &Map<String, Value>) -> Value {
    json!({
        "projects": repair_project_partitions(object),
        "scroll": repair_scroll(object),
    })
}

fn parse_agent_history_version(object: &Map<String, Value>) -> Result<u64, ViewStateDecodeError> {
    let Some(raw) = object.get("version") else {
        return Ok(0);
    };
    let Value::Number(number) = raw else {
        return Err(ViewStateDecodeError::Invalid);
    };
    if let Some(version) = number.as_u64() {
        return Ok(version);
    }
    if number.as_f64().is_some_and(|value| value >= 1.0) {
        return Err(ViewStateDecodeError::UnsupportedVersion);
    }
    Err(ViewStateDecodeError::Invalid)
}

fn repair_agent_history(object: &Map<String, Value>) -> Result<Value, ViewStateDecodeError> {
    let version = parse_agent_history_version(object)?;
    if version > u64::from(AGENT_HISTORY_STATE_VERSION) {
        return Err(ViewStateDecodeError::UnsupportedVersion);
    }
    // 旧记录只有未归属展开布尔；显式值保留，缺失按首次出现默认展开。
    let path_unknown_expanded = object
        .get("path_unknown_expanded")
        .and_then(Value::as_bool)
        .or_else(|| object.get("unassigned_expanded").and_then(Value::as_bool))
        .unwrap_or(true);
    Ok(json!({
        "version": AGENT_HISTORY_STATE_VERSION,
        "projects": repair_project_partitions(object),
        "paths": repair_history_paths(object),
        "path_unknown_expanded": path_unknown_expanded,
        "scroll": repair_scroll(object),
    }))
}

fn repair_history_paths(object: &Map<String, Value>) -> Vec<Value> {
    let mut seen = BTreeSet::new();
    let mut paths = Vec::new();
    if let Some(Value::Array(items)) = object.get("paths") {
        for item in items {
            let Some(entry) = item.as_object() else {
                continue;
            };
            let Some(path) = entry.get("path").and_then(Value::as_str) else {
                continue;
            };
            let Ok(path) = normalize_history_path_key(path) else {
                continue;
            };
            if !seen.insert(path.clone()) {
                continue;
            }
            let expanded = entry
                .get("expanded")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            paths.push(json!({"path": path, "expanded": expanded}));
        }
    }
    paths.sort_by(|left, right| {
        left.get("path")
            .and_then(Value::as_str)
            .cmp(&right.get("path").and_then(Value::as_str))
    });
    paths
}

fn repair_project_partitions(object: &Map<String, Value>) -> Vec<Value> {
    let mut seen = BTreeSet::new();
    let mut projects = Vec::new();
    if let Some(Value::Array(items)) = object.get("projects") {
        for item in items {
            let Some(project) = item.as_object() else {
                continue;
            };
            let Some(project_id) = project
                .get("project_id")
                .and_then(Value::as_str)
                .and_then(|text| ProjectId::from_str(text).ok())
            else {
                continue;
            };
            if !seen.insert(project_id) {
                continue;
            }
            projects.push(json!({
                "project_id": project_id.to_string(),
                "expanded": repair_bool(project, "expanded"),
            }));
        }
    }
    projects
}

fn repair_explorer(object: &Map<String, Value>) -> Value {
    let mut seen = BTreeSet::new();
    let mut projects = Vec::new();
    if let Some(Value::Array(items)) = object.get("projects") {
        for item in items {
            let Some(project) = item.as_object() else {
                continue;
            };
            let Some(project_id) = project
                .get("project_id")
                .and_then(Value::as_str)
                .and_then(|text| ProjectId::from_str(text).ok())
            else {
                continue;
            };
            if !seen.insert(project_id) {
                continue;
            }
            let mut expanded = project
                .get("expanded")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .filter_map(|text| SideViewPath::new(text.to_owned()).ok())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            expanded.sort();
            expanded.dedup();
            let current_row = project
                .get("current_row")
                .and_then(Value::as_str)
                .and_then(|text| SideViewPath::new(text.to_owned()).ok());
            projects.push(json!({
                "project_id": project_id.to_string(),
                "expanded": expanded,
                "current_row": current_row,
                "scroll": repair_scroll(project),
            }));
        }
    }
    json!({ "projects": projects })
}

fn repair_commit(object: &Map<String, Value>) -> Value {
    json!({
        "changes_collapsed": repair_bool(object, "changes_collapsed"),
        "unversioned_collapsed": repair_bool(object, "unversioned_collapsed"),
        "ignored_collapsed": repair_bool(object, "ignored_collapsed"),
        "show_ignored": repair_bool(object, "show_ignored"),
        "scroll": repair_scroll(object),
    })
}

fn repair_bool(object: &Map<String, Value>, field: &str) -> bool {
    object.get(field).and_then(Value::as_bool).unwrap_or(false)
}

fn repair_scroll(object: &Map<String, Value>) -> f64 {
    object
        .get("scroll")
        .and_then(Value::as_f64)
        .filter(|scroll| scroll.is_finite() && *scroll >= 0.0)
        .unwrap_or(0.0)
}

/// AgentHistory 版本先分类：旧版字段集由修复器迁移，未来版本保持不可覆盖。
fn decode_agent_history_state(text: &str) -> Result<Value, ViewStateDecodeError> {
    let value: Value = serde_json::from_str(text).map_err(|_| ViewStateDecodeError::Invalid)?;
    let object = value.as_object().ok_or(ViewStateDecodeError::Invalid)?;
    let version = parse_agent_history_version(object)?;
    if version > u64::from(AGENT_HISTORY_STATE_VERSION) {
        return Err(ViewStateDecodeError::UnsupportedVersion);
    }
    if version < u64::from(AGENT_HISTORY_STATE_VERSION) {
        return Err(ViewStateDecodeError::Invalid);
    }
    decode::<AgentHistoryState>(text)
}

/// 根身份版本先分类：旧版本按无记录处理，未来版本保持不可覆盖。
fn decode_agent_files_state(text: &str) -> Result<Value, ViewStateDecodeError> {
    let probe: AgentFilesStateVersionProbe =
        serde_json::from_str(text).map_err(|_| ViewStateDecodeError::Invalid)?;
    if probe.version < AGENT_FILES_STATE_VERSION {
        return Err(ViewStateDecodeError::OutdatedVersion);
    }
    if probe.version > AGENT_FILES_STATE_VERSION {
        return Err(ViewStateDecodeError::UnsupportedVersion);
    }
    let mut state: AgentFilesState =
        serde_json::from_str(text).map_err(|_| ViewStateDecodeError::Invalid)?;
    state
        .normalize()
        .map_err(|_| ViewStateDecodeError::Invalid)?;
    serde_json::to_value(state).map_err(|_| ViewStateDecodeError::Invalid)
}

trait Normalize {
    fn normalize(&mut self) -> Result<(), InvalidViewState>;
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationState {
    projects: Vec<NavigationProjectState>,
    scroll: f64,
}

impl NavigationState {
    pub fn project_count(&self) -> usize {
        self.projects.len()
    }

    pub fn scroll(&self) -> f64 {
        self.scroll
    }

    pub fn set_scroll(&mut self, scroll: f64) {
        self.scroll = sanitize_scroll(scroll);
    }
}

impl Normalize for NavigationState {
    fn normalize(&mut self) -> Result<(), InvalidViewState> {
        canonical_unique_by(&mut self.projects, |project| project.project_id)?;
        normalize_scroll(&mut self.scroll)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct NavigationProjectState {
    #[serde(
        serialize_with = "serialize_stable_id",
        deserialize_with = "deserialize_stable_id"
    )]
    project_id: ProjectId,
    expanded: bool,
}

/// Agent 历史视图的展开分区与滚动；查询与选中是瞬态。
///
/// 项目分组按 `ProjectId`、路径分组按归一化词法根路径持久化；
/// 首次出现的分区不落记录，读取方按默认展开处理。
pub const AGENT_HISTORY_STATE_VERSION: u32 = 1;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentHistoryState {
    version: u32,
    projects: Vec<AgentHistoryProjectState>,
    paths: Vec<AgentHistoryPathState>,
    path_unknown_expanded: bool,
    scroll: f64,
}

impl Default for AgentHistoryState {
    fn default() -> Self {
        Self {
            version: AGENT_HISTORY_STATE_VERSION,
            projects: Vec::new(),
            paths: Vec::new(),
            path_unknown_expanded: true,
            scroll: 0.0,
        }
    }
}

impl AgentHistoryState {
    pub fn version(&self) -> u32 {
        self.version
    }

    /// 按项目身份读取分组；缺失表示默认展开。
    pub fn project(&self, project_id: ProjectId) -> Option<&AgentHistoryProjectState> {
        self.projects
            .iter()
            .find(|project| project.project_id == project_id)
    }

    /// 按需创建分组；插入后保持稳定身份排序。
    pub fn project_mut(&mut self, project_id: ProjectId) -> &mut AgentHistoryProjectState {
        let index = match self
            .projects
            .binary_search_by_key(&project_id, |project| project.project_id)
        {
            Ok(index) => index,
            Err(index) => {
                self.projects
                    .insert(index, AgentHistoryProjectState::new(project_id));
                index
            }
        };
        &mut self.projects[index]
    }

    pub fn projects(&self) -> &[AgentHistoryProjectState] {
        &self.projects
    }

    /// 按归一化词法路径读取路径分组；缺失表示首次出现、默认展开。
    pub fn path(&self, path: &str) -> Option<&AgentHistoryPathState> {
        let key = normalize_history_path_key(path).ok()?;
        self.paths.iter().find(|group| group.path == key)
    }

    /// 按需创建路径分组；空白键拒绝，键先归一化为词法路径，插入后保持排序。
    pub fn path_mut(&mut self, path: &str) -> Result<&mut AgentHistoryPathState, InvalidViewState> {
        let key = normalize_history_path_key(path)?;
        let index = match self
            .paths
            .binary_search_by(|group| group.path.as_str().cmp(key.as_str()))
        {
            Ok(index) => index,
            Err(index) => {
                self.paths.insert(index, AgentHistoryPathState::new(&key));
                index
            }
        };
        Ok(&mut self.paths[index])
    }

    pub fn paths(&self) -> &[AgentHistoryPathState] {
        &self.paths
    }

    pub fn path_unknown_expanded(&self) -> bool {
        self.path_unknown_expanded
    }

    pub fn set_path_unknown_expanded(&mut self, expanded: bool) {
        self.path_unknown_expanded = expanded;
    }

    pub fn scroll(&self) -> f64 {
        self.scroll
    }

    pub fn set_scroll(&mut self, scroll: f64) {
        self.scroll = sanitize_scroll(scroll);
    }
}

impl Normalize for AgentHistoryState {
    fn normalize(&mut self) -> Result<(), InvalidViewState> {
        if self.version != AGENT_HISTORY_STATE_VERSION {
            return Err(InvalidViewState);
        }
        canonical_unique_by(&mut self.projects, |project| project.project_id)?;
        if self.paths.iter().any(|group| {
            normalize_history_path_key(&group.path).ok().as_deref() != Some(group.path.as_str())
        }) {
            return Err(InvalidViewState);
        }
        canonical_unique_by(&mut self.paths, |group| group.path.clone())?;
        normalize_scroll(&mut self.scroll)
    }
}

/// 路径分组展开态；按归一化词法根路径持久化，默认展开。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentHistoryPathState {
    path: String,
    expanded: bool,
}

impl AgentHistoryPathState {
    fn new(path: &str) -> Self {
        Self {
            path: path.to_owned(),
            expanded: true,
        }
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn expanded(&self) -> bool {
        self.expanded
    }

    pub fn set_expanded(&mut self, expanded: bool) {
        self.expanded = expanded;
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentHistoryProjectState {
    #[serde(
        serialize_with = "serialize_stable_id",
        deserialize_with = "deserialize_stable_id"
    )]
    project_id: ProjectId,
    expanded: bool,
}

impl AgentHistoryProjectState {
    fn new(project_id: ProjectId) -> Self {
        Self {
            project_id,
            expanded: true,
        }
    }

    pub fn project_id(&self) -> ProjectId {
        self.project_id
    }

    pub fn expanded(&self) -> bool {
        self.expanded
    }

    pub fn set_expanded(&mut self, expanded: bool) {
        self.expanded = expanded;
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExplorerState {
    projects: Vec<ExplorerProjectState>,
}

impl ExplorerState {
    /// 按项目身份读取持久分区；缺失表示该项目尚无持久展开事实。
    pub fn project(&self, project_id: ProjectId) -> Option<&ExplorerProjectState> {
        self.projects
            .iter()
            .find(|project| project.project_id == project_id)
    }

    /// 按需创建分区；插入后保持稳定身份排序，编码字节与恢复顺序一致。
    pub fn project_mut(&mut self, project_id: ProjectId) -> &mut ExplorerProjectState {
        let index = match self
            .projects
            .binary_search_by_key(&project_id, |project| project.project_id)
        {
            Ok(index) => index,
            Err(index) => {
                self.projects
                    .insert(index, ExplorerProjectState::new(project_id));
                index
            }
        };
        &mut self.projects[index]
    }
}

impl Normalize for ExplorerState {
    fn normalize(&mut self) -> Result<(), InvalidViewState> {
        canonical_unique_by(&mut self.projects, |project| project.project_id)?;
        for project in &mut self.projects {
            canonical_unique(&mut project.expanded)?;
            normalize_scroll(&mut project.scroll)?;
        }
        Ok(())
    }
}

/// Explorer 单项目持久分区；字段私有，运行态只经方法读写。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExplorerProjectState {
    #[serde(
        serialize_with = "serialize_stable_id",
        deserialize_with = "deserialize_stable_id"
    )]
    project_id: ProjectId,
    expanded: Vec<SideViewPath>,
    #[serde(deserialize_with = "deserialize_required_option")]
    current_row: Option<SideViewPath>,
    scroll: f64,
}

impl ExplorerProjectState {
    fn new(project_id: ProjectId) -> Self {
        Self {
            project_id,
            expanded: Vec::new(),
            current_row: None,
            scroll: 0.0,
        }
    }

    pub fn expanded(&self) -> impl Iterator<Item = &SideViewPath> {
        self.expanded.iter()
    }

    pub fn current_row(&self) -> Option<&SideViewPath> {
        self.current_row.as_ref()
    }

    pub fn scroll(&self) -> f64 {
        self.scroll
    }

    /// 展开集合是树快照；重复路径按最后一次状态去重并保持有序。
    pub fn set_expanded(&mut self, expanded: Vec<SideViewPath>) {
        let mut expanded = expanded;
        expanded.sort();
        expanded.dedup();
        self.expanded = expanded;
    }

    pub fn set_current_row(&mut self, row: Option<SideViewPath>) {
        self.current_row = row;
    }

    pub fn set_scroll(&mut self, scroll: f64) {
        self.scroll = sanitize_scroll(scroll);
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommitState {
    changes_collapsed: bool,
    unversioned_collapsed: bool,
    ignored_collapsed: bool,
    show_ignored: bool,
    scroll: f64,
}

impl CommitState {
    pub fn changes_collapsed(&self) -> bool {
        self.changes_collapsed
    }

    pub fn unversioned_collapsed(&self) -> bool {
        self.unversioned_collapsed
    }

    pub fn ignored_collapsed(&self) -> bool {
        self.ignored_collapsed
    }

    pub fn show_ignored(&self) -> bool {
        self.show_ignored
    }

    pub fn scroll(&self) -> f64 {
        self.scroll
    }

    pub fn set_changes_collapsed(&mut self, value: bool) {
        self.changes_collapsed = value;
    }

    pub fn set_unversioned_collapsed(&mut self, value: bool) {
        self.unversioned_collapsed = value;
    }

    pub fn set_ignored_collapsed(&mut self, value: bool) {
        self.ignored_collapsed = value;
    }

    pub fn set_show_ignored(&mut self, value: bool) {
        self.show_ignored = value;
    }

    pub fn set_scroll(&mut self, value: f64) {
        self.scroll = sanitize_scroll(value);
    }
}

impl Normalize for CommitState {
    fn normalize(&mut self) -> Result<(), InvalidViewState> {
        normalize_scroll(&mut self.scroll)
    }
}

/// AgentFiles ViewState 版本；根身份（id＋路径）变更随此版本升级。
pub const AGENT_FILES_STATE_VERSION: u64 = 2;

/// 根分区路径：词法绝对路径，只作稳定身份，不做真实解析。
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct AgentRootPath(String);

impl AgentRootPath {
    pub fn new(text: String) -> Result<Self, InvalidViewState> {
        let bytes = text.as_bytes();
        let has_drive = bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && matches!(bytes[2], b'\\' | b'/');
        let rooted = text.starts_with('\\') || text.starts_with('/');
        if text.is_empty() || text.chars().any(char::is_control) || (!has_drive && !rooted) {
            return Err(InvalidViewState);
        }
        Ok(Self(text))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for AgentRootPath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for AgentRootPath {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        Self::new(String::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}

/// 根分区身份：稳定 id 与根目录路径共同定位，改路径即新身份。
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct AgentRootIdentity {
    root_id: AgentRootId,
    path: AgentRootPath,
}

impl AgentRootIdentity {
    pub const fn new(root_id: AgentRootId, path: AgentRootPath) -> Self {
        Self { root_id, path }
    }

    pub const fn root_id(&self) -> AgentRootId {
        self.root_id
    }

    pub fn path(&self) -> &AgentRootPath {
        &self.path
    }
}

#[derive(Clone, Debug, Default)]
pub struct AgentFilesState {
    roots: Vec<AgentRootState>,
    current_row: Option<AgentCurrentRow>,
    scroll: f64,
}

impl AgentFilesState {
    /// 写入单根展开快照；目录排序并去重，与解码归一保持同一形态。
    pub fn set_root(
        &mut self,
        identity: &AgentRootIdentity,
        expanded: bool,
        mut directories: Vec<SideViewPath>,
    ) {
        directories.sort();
        directories.dedup();
        if let Some(root) = self
            .roots
            .iter_mut()
            .find(|root| root.identity() == *identity)
        {
            root.expanded = expanded;
            root.directories = directories;
        } else {
            self.roots.push(AgentRootState {
                agent_root_id: identity.root_id,
                root_path: identity.path.clone(),
                expanded,
                directories,
            });
        }
        self.roots.sort_by(|left, right| {
            left.agent_root_id
                .cmp(&right.agent_root_id)
                .then_with(|| left.root_path.cmp(&right.root_path))
        });
    }

    /// `None` 表示该身份没有持久记录（新根保持运行态默认展开）。
    pub fn root_expanded(&self, identity: &AgentRootIdentity) -> Option<bool> {
        self.roots
            .iter()
            .find(|root| root.identity() == *identity)
            .map(|root| root.expanded)
    }

    pub fn root_directories<'a>(
        &'a self,
        identity: &'a AgentRootIdentity,
    ) -> impl Iterator<Item = &'a SideViewPath> + 'a {
        self.roots
            .iter()
            .filter(move |root| root.identity() == *identity)
            .flat_map(|root| root.directories.iter())
    }

    /// 全部分区快照；保留暂时缺失根的记录由调用方合并。
    pub fn partitions(&self) -> impl Iterator<Item = (AgentRootIdentity, bool, &[SideViewPath])> {
        self.roots
            .iter()
            .map(|root| (root.identity(), root.expanded, root.directories.as_slice()))
    }

    /// 当前行连同所属根身份返回；`Some((identity, None))` 表示根自身。
    pub fn current_row(&self) -> Option<(AgentRootIdentity, Option<&SideViewPath>)> {
        self.current_row
            .as_ref()
            .map(|current| (current.identity(), current.path.as_ref()))
    }

    pub fn set_current_row(&mut self, identity: &AgentRootIdentity, path: Option<SideViewPath>) {
        self.current_row = self
            .roots
            .iter()
            .any(|root| root.identity() == *identity)
            .then(|| AgentCurrentRow {
                agent_root_id: identity.root_id,
                root_path: identity.path.clone(),
                path,
            });
    }

    pub fn scroll(&self) -> f64 {
        self.scroll
    }

    pub fn set_scroll(&mut self, scroll: f64) {
        self.scroll = sanitize_scroll(scroll);
    }
}

impl Serialize for AgentFilesState {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        AgentFilesStateRef {
            version: AGENT_FILES_STATE_VERSION,
            roots: &self.roots,
            current_row: &self.current_row,
            scroll: self.scroll,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for AgentFilesState {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let wire = AgentFilesStateWire::deserialize(deserializer)?;
        if wire.version != AGENT_FILES_STATE_VERSION {
            return Err(serde::de::Error::custom(
                "unsupported AgentFilesState version",
            ));
        }
        Ok(Self {
            roots: wire.roots,
            current_row: wire.current_row,
            scroll: wire.scroll,
        })
    }
}

impl Normalize for AgentFilesState {
    fn normalize(&mut self) -> Result<(), InvalidViewState> {
        self.roots.sort_by_key(|left| left.identity());
        if self
            .roots
            .windows(2)
            .any(|pair| pair[0].identity() == pair[1].identity())
        {
            return Err(InvalidViewState);
        }
        for root in &mut self.roots {
            canonical_unique(&mut root.directories)?;
        }
        if self.current_row.as_ref().is_some_and(|current| {
            !self
                .roots
                .iter()
                .any(|root| root.identity() == current.identity())
        }) {
            return Err(InvalidViewState);
        }
        normalize_scroll(&mut self.scroll)
    }
}

/// 状态版本只用于区分旧记录；字段解析在版本匹配后进行。
#[derive(Deserialize)]
struct AgentFilesStateVersionProbe {
    #[serde(default)]
    version: u64,
}

#[derive(Serialize)]
struct AgentFilesStateRef<'a> {
    version: u64,
    roots: &'a [AgentRootState],
    current_row: &'a Option<AgentCurrentRow>,
    scroll: f64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AgentFilesStateWire {
    version: u64,
    roots: Vec<AgentRootState>,
    #[serde(deserialize_with = "deserialize_required_option")]
    current_row: Option<AgentCurrentRow>,
    scroll: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AgentRootState {
    #[serde(
        serialize_with = "serialize_stable_id",
        deserialize_with = "deserialize_stable_id"
    )]
    agent_root_id: AgentRootId,
    root_path: AgentRootPath,
    expanded: bool,
    directories: Vec<SideViewPath>,
}

impl AgentRootState {
    fn identity(&self) -> AgentRootIdentity {
        AgentRootIdentity::new(self.agent_root_id, self.root_path.clone())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AgentCurrentRow {
    #[serde(
        serialize_with = "serialize_stable_id",
        deserialize_with = "deserialize_stable_id"
    )]
    agent_root_id: AgentRootId,
    root_path: AgentRootPath,
    #[serde(deserialize_with = "deserialize_required_option")]
    path: Option<SideViewPath>,
}

impl AgentCurrentRow {
    fn identity(&self) -> AgentRootIdentity {
        AgentRootIdentity::new(self.agent_root_id, self.root_path.clone())
    }
}

/// 视图状态内的根相对路径；空路径由根节点身份表达，不伪造为文件行。
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct SideViewPath(String);

impl SideViewPath {
    pub fn new(text: String) -> Result<Self, InvalidViewState> {
        let bytes = text.as_bytes();
        let drive_prefixed = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
        if text.is_empty()
            || text.starts_with('/')
            || text.ends_with('/')
            || bytes.iter().any(|byte| matches!(byte, b'\\' | 0))
            || drive_prefixed
            || text
                .split('/')
                .any(|segment| matches!(segment, "" | "." | ".."))
        {
            return Err(InvalidViewState);
        }
        Ok(Self(text))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SideViewPath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for SideViewPath {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        Self::new(String::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}

fn canonical_unique_by<T, K: Ord>(
    items: &mut [T],
    key: impl Fn(&T) -> K,
) -> Result<(), InvalidViewState> {
    items.sort_by_key(&key);
    if items.windows(2).any(|pair| key(&pair[0]) == key(&pair[1])) {
        return Err(InvalidViewState);
    }
    Ok(())
}

fn canonical_unique<T: Ord>(items: &mut [T]) -> Result<(), InvalidViewState> {
    items.sort();
    if items.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(InvalidViewState);
    }
    Ok(())
}

fn normalize_history_path_key(path: &str) -> Result<String, InvalidViewState> {
    if path.trim().is_empty() {
        return Err(InvalidViewState);
    }
    let normalized = slterm_path::lexical_key(std::path::Path::new(path));
    if normalized.trim().is_empty() {
        return Err(InvalidViewState);
    }
    Ok(normalized)
}

fn sanitize_scroll(scroll: f64) -> f64 {
    if scroll.is_finite() {
        scroll.max(0.0)
    } else {
        0.0
    }
}

fn normalize_scroll(scroll: &mut f64) -> Result<(), InvalidViewState> {
    if !scroll.is_finite() || *scroll < 0.0 {
        return Err(InvalidViewState);
    }
    if *scroll == 0.0 {
        *scroll = 0.0;
    }
    Ok(())
}

fn serialize_stable_id<T, S>(id: &T, serializer: S) -> Result<S::Ok, S::Error>
where
    T: fmt::Display,
    S: Serializer,
{
    serializer.serialize_str(&id.to_string())
}

fn deserialize_stable_id<'de, T, D>(deserializer: D) -> Result<T, D::Error>
where
    T: FromStr,
    T::Err: fmt::Display,
    D: Deserializer<'de>,
{
    T::from_str(&String::deserialize(deserializer)?).map_err(serde::de::Error::custom)
}

/// 带自定义反序列化的 Option 默认关闭缺字段隐式 None，null 仍表示无当前行。
fn deserialize_required_option<'de, T, D>(deserializer: D) -> Result<Option<T>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Option::<T>::deserialize(deserializer)
}
