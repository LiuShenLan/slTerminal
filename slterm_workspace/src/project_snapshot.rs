//! 项目聚合与其逻辑终端元数据的一致快照。

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use slterm_agents::AgentSession;
use slterm_document::DocumentId;
use slterm_path::{CanonicalPath, ResolvedPath};
use slterm_split::SplitDirection;

use crate::{
    LayoutError, LogicalSize, PanelGroup, PanelGroupId, Project, ProjectId, ProjectLayout,
    ProjectRegistry, ProjectRegistryError, RunIntent, TerminalId, TerminalMetadata, TerminalRecord,
    TerminalRecordError, ViewKey,
};

/// 在既有组末尾或空项目首组打开逻辑终端的输入。
#[derive(Clone, Debug)]
pub struct NewTerminalSpec {
    pub project_id: ProjectId,
    pub terminal_id: TerminalId,
    /// 非空布局中的目标组；空布局中作为首组身份。
    pub target_group: PanelGroupId,
    pub shell: CanonicalPath,
    /// 缺省使用项目根；显式目录必须位于项目根内。
    pub cwd: Option<CanonicalPath>,
    /// 调用方已通过 PathPolicy 校验的额外 cwd 授权根（如终端能力 AgentRoot）。
    /// 只作为项目根之外的显式例外，未提供时仍执行项目根包含检查。
    pub cwd_root_grant: Option<CanonicalPath>,
    pub custom_title: Option<String>,
}

/// 从目标组拆分出带新逻辑终端的新组。
#[derive(Clone, Debug)]
pub struct SplitTerminalSpec {
    pub new_terminal: NewTerminalSpec,
    pub new_group_id: PanelGroupId,
    pub direction: SplitDirection,
    pub ratio: f32,
    pub viewport: LogicalSize,
}

/// 快照命令的布局、记录或一致性错误。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectCommandError {
    Registry(ProjectRegistryError),
    Layout(LayoutError),
    Record(TerminalRecordError),
    Snapshot(ProjectSnapshotError),
    TerminalCwdOutsideProject,
}

impl fmt::Display for ProjectCommandError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("项目快照命令失败")
    }
}

impl std::error::Error for ProjectCommandError {}

impl From<ProjectRegistryError> for ProjectCommandError {
    fn from(error: ProjectRegistryError) -> Self {
        Self::Registry(error)
    }
}

impl From<LayoutError> for ProjectCommandError {
    fn from(error: LayoutError) -> Self {
        Self::Layout(error)
    }
}

impl From<TerminalRecordError> for ProjectCommandError {
    fn from(error: TerminalRecordError) -> Self {
        Self::Record(error)
    }
}

impl From<ProjectSnapshotError> for ProjectCommandError {
    fn from(error: ProjectSnapshotError) -> Self {
        Self::Snapshot(error)
    }
}

/// 项目快照的跨记录约束错误。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectSnapshotError {
    Project(ProjectRegistryError),
    DuplicateTerminal(TerminalId),
    TerminalProjectNotFound(TerminalId),
    TerminalProjectMismatch(TerminalId),
    MissingTerminal(TerminalId),
    OrphanTerminal(TerminalId),
    MissingDocument(DocumentId),
    DuplicateDocument(DocumentId),
    OrphanDocument(DocumentId),
    DocumentLocationConflict(DocumentId),
}

impl fmt::Display for ProjectSnapshotError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("项目快照与逻辑终端记录不一致")
    }
}

impl std::error::Error for ProjectSnapshotError {}

impl From<ProjectRegistryError> for ProjectSnapshotError {
    fn from(error: ProjectRegistryError) -> Self {
        Self::Project(error)
    }
}

/// 同一事务保存与恢复的项目聚合和逻辑终端集合。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClosedViews {
    terminals: Vec<TerminalRecord>,
    documents: Vec<(DocumentId, ResolvedPath)>,
}

impl ClosedViews {
    pub fn terminals(&self) -> &[TerminalRecord] {
        &self.terminals
    }

    pub fn documents(&self) -> &[(DocumentId, ResolvedPath)] {
        &self.documents
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProjectSnapshot {
    registry: ProjectRegistry,
    terminals: BTreeMap<TerminalId, TerminalRecord>,
    documents: BTreeMap<DocumentId, ResolvedPath>,
}

impl ProjectSnapshot {
    pub fn restore(
        registry: ProjectRegistry,
        terminals: Vec<TerminalRecord>,
    ) -> Result<Self, ProjectSnapshotError> {
        Self::restore_with_documents(registry, terminals, Vec::new())
    }

    pub fn restore_with_documents(
        registry: ProjectRegistry,
        terminals: Vec<TerminalRecord>,
        documents: Vec<(DocumentId, ResolvedPath)>,
    ) -> Result<Self, ProjectSnapshotError> {
        let mut terminal_map = BTreeMap::new();
        for record in terminals {
            let id = record.id();
            if terminal_map.insert(id, record).is_some() {
                return Err(ProjectSnapshotError::DuplicateTerminal(id));
            }
        }
        let mut document_map = BTreeMap::new();
        for (id, location) in documents {
            if document_map.insert(id, location).is_some() {
                return Err(ProjectSnapshotError::DuplicateDocument(id));
            }
        }
        let snapshot = Self {
            registry,
            terminals: terminal_map,
            documents: document_map,
        };
        snapshot.validate()?;
        Ok(snapshot)
    }

    /// 启动恢复只归一跨记录引用；身份与其他结构损坏仍然报错。
    pub fn recover(
        registry: ProjectRegistry,
        terminals: Vec<TerminalRecord>,
    ) -> Result<Self, ProjectSnapshotError> {
        Self::recover_with_documents(registry, terminals, Vec::new())
    }

    pub fn recover_with_documents(
        registry: ProjectRegistry,
        terminals: Vec<TerminalRecord>,
        documents: Vec<(DocumentId, ResolvedPath)>,
    ) -> Result<Self, ProjectSnapshotError> {
        registry.validate()?;
        let mut terminal_map = BTreeMap::new();
        for record in terminals {
            let id = record.id();
            if terminal_map.insert(id, record).is_some() {
                return Err(ProjectSnapshotError::DuplicateTerminal(id));
            }
        }
        let mut document_map = BTreeMap::new();
        for (id, location) in documents {
            if document_map.insert(id, location).is_some() {
                return Err(ProjectSnapshotError::DuplicateDocument(id));
            }
        }
        let mut recovered = Self {
            registry,
            terminals: terminal_map,
            documents: document_map,
        };
        let mut detached_views = Vec::new();
        for project in recovered.registry.projects() {
            for view in project.layout().view_keys() {
                let detached = match &view {
                    ViewKey::Terminal {
                        project_id,
                        terminal_id,
                    } => !recovered
                        .terminals
                        .get(terminal_id)
                        .is_some_and(|record| record.project_id() == *project_id),
                    ViewKey::Editor { document_id, .. }
                    | ViewKey::Markdown { document_id, .. }
                    | ViewKey::Diff { document_id, .. } => {
                        !recovered.documents.contains_key(document_id)
                    }
                    _ => false,
                };
                if detached {
                    detached_views.push(view);
                }
            }
        }
        for view in detached_views {
            let project_id = view.project_id().expect("终端视图必须属于项目");
            recovered
                .registry
                .edit_layout(project_id, |layout| layout.close_view(&view))
                .expect("项目布局必须属于既有项目且视图必须存在于原布局");
        }
        let referenced = recovered
            .registry
            .projects()
            .iter()
            .flat_map(|project| project.layout().view_keys())
            .filter_map(|view| match view {
                ViewKey::Terminal { terminal_id, .. } => Some(terminal_id),
                _ => None,
            })
            .collect::<BTreeSet<_>>();
        recovered
            .terminals
            .retain(|terminal_id, _| referenced.contains(terminal_id));
        recovered.retain_referenced_documents();
        recovered.validate()?;
        Ok(recovered)
    }

    /// 在同一候选中登记 Document 元数据并打开 Editor 视图。
    pub fn with_opened_document(
        &self,
        project_id: ProjectId,
        target_group: PanelGroupId,
        document_id: DocumentId,
        location: ResolvedPath,
    ) -> Result<(Self, ViewKey), ProjectCommandError> {
        self.validate()?;
        if self
            .documents
            .get(&document_id)
            .is_some_and(|existing| existing != &location)
        {
            return Err(ProjectSnapshotError::DocumentLocationConflict(document_id).into());
        }
        if self.documents.iter().any(|(existing_id, existing)| {
            *existing_id != document_id && document_locations_conflict(existing, &location)
        }) {
            return Err(ProjectSnapshotError::DocumentLocationConflict(document_id).into());
        }
        let preferred = ViewKey::Editor {
            project_id,
            document_id,
        };
        let alternate = ViewKey::Markdown {
            project_id,
            document_id,
        };
        let initial = if slterm_document::LanguageRegistry::new()
            .for_path(location.canonical_path().as_path())
            == Some(slterm_document::LanguageId::Markdown)
        {
            alternate.clone()
        } else {
            preferred.clone()
        };
        let mut candidate = self.clone();
        candidate.documents.insert(document_id, location);
        let existing_layout = candidate
            .registry
            .project(project_id)
            .ok_or(ProjectRegistryError::ProjectNotFound)?
            .layout();
        let contains = |view: &ViewKey| {
            existing_layout.group_ids().into_iter().any(|group_id| {
                existing_layout
                    .group(group_id)
                    .is_some_and(|group| group.views().contains(view))
            })
        };
        // 普通打开复用同项目既有 Editor／Markdown；首开形态由语言注册表决定。
        let view = if contains(&preferred) {
            preferred
        } else if contains(&alternate) {
            alternate
        } else {
            initial
        };
        candidate.open_view(project_id, target_group, view.clone())?;
        Ok((candidate, view))
    }

    /// 打开不新增 Document 的固定视图；同键已存在时只激活，不重复插入。
    pub fn with_opened_view(
        &self,
        project_id: ProjectId,
        target_group: PanelGroupId,
        view: ViewKey,
    ) -> Result<Self, ProjectCommandError> {
        self.validate()?;
        let mut candidate = self.clone();
        candidate.open_view(project_id, target_group, view)?;
        Ok(candidate)
    }

    fn open_view(
        &mut self,
        project_id: ProjectId,
        target_group: PanelGroupId,
        view: ViewKey,
    ) -> Result<(), ProjectCommandError> {
        self.edit_layout(project_id, |layout| {
            if let Some(group_id) = layout.group_ids().into_iter().find(|group_id| {
                layout
                    .group(*group_id)
                    .is_some_and(|group| group.views().contains(&view))
            }) {
                layout.activate_view(group_id, &view)?;
            } else if layout.tree().is_none() {
                let group = PanelGroup::new(vec![view.clone()], view.clone())?;
                layout.open_first_group(target_group, group)?;
            } else {
                layout.insert_view(target_group, view)?;
            }
            Ok(())
        })
    }

    /// 生成新增逻辑终端的候选快照；任何失败都不修改原快照。
    pub fn with_new_terminal(
        &self,
        spec: NewTerminalSpec,
    ) -> Result<(Self, TerminalRecord), ProjectCommandError> {
        self.validate()?;
        let mut candidate = self.clone();
        let (record, view) = candidate.prepare_record(&spec)?;
        candidate
            .registry
            .edit_layout(spec.project_id, |layout| {
                if layout.tree().is_none() {
                    let group = PanelGroup::new(vec![view.clone()], view)?;
                    layout.open_first_group(spec.target_group, group)?;
                } else {
                    layout.insert_view(spec.target_group, view)?;
                }
                Ok(())
            })
            .map_err(|error| match error {
                crate::ProjectLayoutEditError::Registry(error) => {
                    ProjectCommandError::Registry(error)
                }
                crate::ProjectLayoutEditError::Edit(error) => error,
            })?;
        candidate.add_terminal(record.clone())?;
        candidate.validate()?;
        Ok((candidate, record))
    }

    /// 生成拆分逻辑终端的候选快照；新组从创建起即包含新视图。
    pub fn with_split_terminal(
        &self,
        spec: SplitTerminalSpec,
    ) -> Result<(Self, TerminalRecord), ProjectCommandError> {
        self.validate()?;
        let mut candidate = self.clone();
        let (record, view) = candidate.prepare_record(&spec.new_terminal)?;
        let group = PanelGroup::new(vec![view.clone()], view)?;
        candidate
            .registry
            .edit_layout(spec.new_terminal.project_id, |layout| {
                layout.split(
                    spec.new_terminal.target_group,
                    spec.new_group_id,
                    group,
                    spec.direction,
                    spec.ratio,
                    spec.viewport,
                )
            })
            .map_err(|error| match error {
                crate::ProjectLayoutEditError::Registry(error) => {
                    ProjectCommandError::Registry(error)
                }
                crate::ProjectLayoutEditError::Edit(error) => ProjectCommandError::Layout(error),
            })?;
        candidate.add_terminal(record.clone())?;
        candidate.validate()?;
        Ok((candidate, record))
    }

    /// 生成移除项目的候选快照；项目拥有的逻辑终端一并移除。
    pub fn without_project(&self, id: ProjectId) -> Result<(Self, Project), ProjectCommandError> {
        self.validate()?;
        let mut candidate = self.clone();
        let removed = candidate.registry.remove_project(id)?;
        candidate
            .terminals
            .retain(|_, record| record.project_id() != id);
        candidate.retain_referenced_documents();
        candidate.validate()?;
        Ok((candidate, removed))
    }

    /// 生成关闭逻辑终端的候选快照；最后关闭后保留项目空态。
    pub fn without_terminal(
        &self,
        id: TerminalId,
    ) -> Result<(Self, TerminalRecord), ProjectCommandError> {
        let (candidate, mut removed) = self.without_terminals(&[id])?;
        Ok((
            candidate,
            removed.pop().expect("单终端关闭必须返回一个记录"),
        ))
    }

    /// 在同一候选中关闭混合逻辑视图；只有失去全部引用的 Document 才移除记录。
    pub fn without_views(
        &self,
        views: &[ViewKey],
    ) -> Result<(Self, ClosedViews), ProjectCommandError> {
        self.validate()?;
        let mut candidate = self.clone();
        let mut closed = ClosedViews::default();
        for view in views {
            let project_id = view.project_id().ok_or(LayoutError::ProjectMismatch)?;
            let terminal = match view {
                ViewKey::Terminal { terminal_id, .. } => Some(
                    candidate
                        .terminal(*terminal_id)
                        .cloned()
                        .ok_or(ProjectSnapshotError::MissingTerminal(*terminal_id))?,
                ),
                _ => None,
            };
            candidate
                .registry
                .edit_layout(project_id, |layout| layout.close_view(view))
                .map_err(|error| match error {
                    crate::ProjectLayoutEditError::Registry(error) => {
                        ProjectCommandError::Registry(error)
                    }
                    crate::ProjectLayoutEditError::Edit(error) => {
                        ProjectCommandError::Layout(error)
                    }
                })?;
            if let Some(record) = terminal {
                candidate.remove_terminal(record.id())?;
                closed.terminals.push(record);
            }
        }
        candidate.retain_referenced_documents();
        closed.documents = self
            .documents
            .iter()
            .filter(|(id, _)| !candidate.documents.contains_key(*id))
            .map(|(id, location)| (*id, location.clone()))
            .collect();
        candidate.validate()?;
        Ok((candidate, closed))
    }

    /// 在同一候选中关闭全部逻辑终端；任何失败都不修改原快照。
    pub fn without_terminals(
        &self,
        ids: &[TerminalId],
    ) -> Result<(Self, Vec<TerminalRecord>), ProjectCommandError> {
        let views = ids
            .iter()
            .map(|id| {
                self.terminal(*id)
                    .map(|record| ViewKey::Terminal {
                        project_id: record.project_id(),
                        terminal_id: *id,
                    })
                    .ok_or(ProjectSnapshotError::MissingTerminal(*id))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let (candidate, closed) = self.without_views(&views)?;
        Ok((candidate, closed.terminals))
    }

    /// 生成激活逻辑终端的候选快照，只改变布局激活关系。
    pub fn with_active_terminal(&self, id: TerminalId) -> Result<Self, ProjectCommandError> {
        let record = self
            .terminal(id)
            .ok_or(ProjectSnapshotError::MissingTerminal(id))?;
        self.with_active_view(&ViewKey::Terminal {
            project_id: record.project_id(),
            terminal_id: id,
        })
    }

    /// 生成激活既有逻辑视图的候选快照，只改变其所属组的激活关系。
    pub fn with_active_view(&self, view: &ViewKey) -> Result<Self, ProjectCommandError> {
        self.validate()?;
        let project_id = view.project_id().ok_or(LayoutError::ProjectMismatch)?;
        let mut candidate = self.clone();
        candidate.edit_layout(project_id, |layout| {
            let group_id = layout
                .group_ids()
                .into_iter()
                .find(|group_id| {
                    layout
                        .group(*group_id)
                        .is_some_and(|group| group.views().contains(view))
                })
                .ok_or(LayoutError::ViewNotFound)?;
            layout.activate_view(group_id, view)?;
            Ok(())
        })?;
        Ok(candidate)
    }

    /// 生成更新逻辑终端运行意图的候选快照，不改变布局。
    pub fn with_terminal_run_intent(
        &self,
        id: TerminalId,
        run_intent: RunIntent,
    ) -> Result<Self, ProjectCommandError> {
        self.validate()?;
        if self.terminal(id).is_none() {
            return Err(ProjectSnapshotError::MissingTerminal(id).into());
        }
        let mut candidate = self.clone();
        candidate.set_run_intent(id, run_intent)?;
        candidate.validate()?;
        Ok(candidate)
    }

    /// 生成更新自定义标题的候选快照，不改变布局或运行意图。
    ///
    /// 空白与超过 128 个 Unicode 字符的标题拒绝；`None` 表示清除。
    pub fn with_terminal_custom_title(
        &self,
        id: TerminalId,
        custom_title: Option<String>,
    ) -> Result<Self, ProjectCommandError> {
        self.validate()?;
        if self.terminal(id).is_none() {
            return Err(ProjectSnapshotError::MissingTerminal(id).into());
        }
        let mut candidate = self.clone();
        candidate
            .terminals
            .get_mut(&id)
            .expect("存在性已预检")
            .set_custom_title(custom_title)?;
        candidate.validate()?;
        Ok(candidate)
    }

    /// 生成更新 Agent 会话身份的候选快照，不改变布局或运行意图。
    pub fn with_terminal_agent(
        &self,
        id: TerminalId,
        agent: Option<AgentSession>,
    ) -> Result<Self, ProjectCommandError> {
        self.validate()?;
        if self.terminal(id).is_none() {
            return Err(ProjectSnapshotError::MissingTerminal(id).into());
        }
        let mut candidate = self.clone();
        candidate
            .terminals
            .get_mut(&id)
            .expect("存在性已预检")
            .set_agent(agent);
        candidate.validate()?;
        Ok(candidate)
    }

    fn prepare_record(
        &mut self,
        spec: &NewTerminalSpec,
    ) -> Result<(TerminalRecord, ViewKey), ProjectCommandError> {
        if self.terminal(spec.terminal_id).is_some() {
            return Err(ProjectSnapshotError::DuplicateTerminal(spec.terminal_id).into());
        }
        let root = self
            .registry()
            .project(spec.project_id)
            .ok_or(ProjectRegistryError::ProjectNotFound)?
            .root()
            .clone();
        let cwd = spec.cwd.clone().unwrap_or_else(|| root.clone());
        let within_project = cwd.as_path().starts_with(root.as_path());
        let within_grant = spec
            .cwd_root_grant
            .as_ref()
            .is_some_and(|grant| cwd.as_path().starts_with(grant.as_path()));
        if !within_project && !within_grant {
            return Err(ProjectCommandError::TerminalCwdOutsideProject);
        }
        let record = TerminalRecord::new(
            spec.terminal_id,
            spec.project_id,
            cwd,
            spec.shell.clone(),
            TerminalMetadata::new(spec.custom_title.clone(), None),
            RunIntent::Launch,
        )?;
        let view = ViewKey::Terminal {
            project_id: spec.project_id,
            terminal_id: spec.terminal_id,
        };
        Ok((record, view))
    }

    /// 校验项目聚合、布局引用与终端归属约束。
    pub fn validate(&self) -> Result<(), ProjectSnapshotError> {
        self.registry.validate()?;
        let mut seen_documents: Vec<(DocumentId, &ResolvedPath)> = Vec::new();
        for (document_id, location) in &self.documents {
            if seen_documents.iter().any(|(other_id, other)| {
                *other_id != *document_id && document_locations_conflict(other, location)
            }) {
                return Err(ProjectSnapshotError::DocumentLocationConflict(*document_id));
            }
            seen_documents.push((*document_id, location));
        }

        let mut referenced = BTreeSet::new();
        let mut referenced_documents = BTreeSet::new();
        for project in self.registry.projects() {
            for view in project.layout().view_keys() {
                match view {
                    ViewKey::Terminal {
                        project_id,
                        terminal_id,
                    } => {
                        let record = self
                            .terminals
                            .get(&terminal_id)
                            .ok_or(ProjectSnapshotError::MissingTerminal(terminal_id))?;
                        if record.project_id() != project_id {
                            return Err(ProjectSnapshotError::TerminalProjectMismatch(terminal_id));
                        }
                        referenced.insert(terminal_id);
                    }
                    ViewKey::Editor { document_id, .. }
                    | ViewKey::Markdown { document_id, .. }
                    | ViewKey::Diff { document_id, .. } => {
                        if !self.documents.contains_key(&document_id) {
                            return Err(ProjectSnapshotError::MissingDocument(document_id));
                        }
                        referenced_documents.insert(document_id);
                    }
                    _ => {}
                }
            }
        }
        for id in self.documents.keys() {
            if !referenced_documents.contains(id) {
                return Err(ProjectSnapshotError::OrphanDocument(*id));
            }
        }

        for record in self.terminals.values() {
            let id = record.id();
            self.registry
                .project(record.project_id())
                .ok_or(ProjectSnapshotError::TerminalProjectNotFound(id))?;
            if !referenced.contains(&id) {
                return Err(ProjectSnapshotError::OrphanTerminal(id));
            }
        }
        Ok(())
    }

    fn retain_referenced_documents(&mut self) {
        let referenced = self
            .registry
            .projects()
            .iter()
            .flat_map(|project| project.layout().view_keys())
            .filter_map(|view| match view {
                ViewKey::Editor { document_id, .. }
                | ViewKey::Markdown { document_id, .. }
                | ViewKey::Diff { document_id, .. } => Some(document_id),
                _ => None,
            })
            .collect::<BTreeSet<_>>();
        self.documents.retain(|id, _| referenced.contains(id));
    }

    /// 外部改名或另存为只重绑既有 Document 的位置，不改变任何视图身份。
    pub fn with_relocated_document(
        &self,
        document_id: DocumentId,
        location: ResolvedPath,
    ) -> Result<Self, ProjectSnapshotError> {
        self.validate()?;
        if !self.documents.contains_key(&document_id) {
            return Err(ProjectSnapshotError::MissingDocument(document_id));
        }
        if self.documents.iter().any(|(id, existing)| {
            *id != document_id && document_locations_conflict(existing, &location)
        }) {
            return Err(ProjectSnapshotError::DocumentLocationConflict(document_id));
        }
        let mut candidate = self.clone();
        candidate.documents.insert(document_id, location);
        candidate.validate()?;
        Ok(candidate)
    }

    /// 候选内部加入逻辑终端；任何一致性校验失败都保持原快照。
    pub(crate) fn add_terminal(
        &mut self,
        record: TerminalRecord,
    ) -> Result<(), ProjectSnapshotError> {
        let id = record.id();
        if self.terminals.contains_key(&id) {
            return Err(ProjectSnapshotError::DuplicateTerminal(id));
        }
        self.terminals.insert(id, record);
        if let Err(error) = self.validate() {
            self.terminals.remove(&id);
            return Err(error);
        }
        Ok(())
    }

    /// 候选内部移除逻辑终端；布局仍引用或记录缺失时保持原快照。
    pub(crate) fn remove_terminal(
        &mut self,
        id: TerminalId,
    ) -> Result<TerminalRecord, ProjectSnapshotError> {
        let record = self
            .terminals
            .remove(&id)
            .ok_or(ProjectSnapshotError::MissingTerminal(id))?;
        if let Err(error) = self.validate() {
            self.terminals.insert(id, record);
            return Err(error);
        }
        Ok(record)
    }

    /// 更新既有逻辑终端的启动意图。
    pub fn set_run_intent(
        &mut self,
        id: TerminalId,
        run_intent: crate::RunIntent,
    ) -> Result<(), ProjectSnapshotError> {
        self.validate()?;
        let mut candidate = self.clone();
        let record = candidate
            .terminals
            .get_mut(&id)
            .ok_or(ProjectSnapshotError::MissingTerminal(id))?;
        record.set_run_intent(run_intent);
        candidate.validate()?;
        *self = candidate;
        Ok(())
    }

    /// 仅用于构造非法输入快照验证命令拒绝；不暴露给生产调用方。
    #[cfg(test)]
    pub(crate) fn force_remove_view_for_test(&mut self, project_id: ProjectId, view: &ViewKey) {
        self.registry
            .force_layout_mut_for_test(project_id)
            .close_view(view)
            .expect("测试视图必须存在于布局");
    }

    #[cfg(test)]
    pub(crate) fn force_insert_view_for_test(
        &mut self,
        project_id: ProjectId,
        group_id: PanelGroupId,
        view: ViewKey,
    ) {
        self.registry
            .force_layout_mut_for_test(project_id)
            .insert_view(group_id, view)
            .expect("测试视图必须可插入");
    }

    pub const fn registry(&self) -> &ProjectRegistry {
        &self.registry
    }

    /// 事务式修改项目注册表：在候选快照上执行并完整校验，失败不改态。
    pub fn edit_registry<T>(
        &mut self,
        edit: impl FnOnce(&mut ProjectRegistry) -> Result<T, ProjectRegistryError>,
    ) -> Result<T, ProjectCommandError> {
        let mut candidate = self.clone();
        let value = edit(&mut candidate.registry).map_err(ProjectCommandError::from)?;
        candidate.validate().map_err(ProjectCommandError::from)?;
        *self = candidate;
        Ok(value)
    }

    /// 事务式修改项目布局：注册表全局校验与快照闭合校验全部通过才提交。
    pub fn edit_layout<T>(
        &mut self,
        project_id: ProjectId,
        edit: impl FnOnce(&mut ProjectLayout) -> Result<T, ProjectCommandError>,
    ) -> Result<T, ProjectCommandError> {
        let mut candidate = self.clone();
        let value =
            candidate
                .registry
                .edit_layout(project_id, edit)
                .map_err(|error| match error {
                    crate::ProjectLayoutEditError::Registry(error) => {
                        ProjectCommandError::Registry(error)
                    }
                    crate::ProjectLayoutEditError::Edit(error) => error,
                })?;
        candidate.validate().map_err(ProjectCommandError::from)?;
        *self = candidate;
        Ok(value)
    }

    pub fn terminal(&self, id: TerminalId) -> Option<&TerminalRecord> {
        self.terminals.get(&id)
    }

    pub fn document(&self, id: DocumentId) -> Option<&ResolvedPath> {
        self.documents.get(&id)
    }

    pub fn documents(&self) -> impl Iterator<Item = (DocumentId, &ResolvedPath)> {
        self.documents.iter().map(|(id, location)| (*id, location))
    }

    pub fn terminals(&self) -> impl Iterator<Item = &TerminalRecord> {
        self.terminals.values()
    }
}

fn document_locations_conflict(left: &ResolvedPath, right: &ResolvedPath) -> bool {
    match (left.file_identity(), right.file_identity()) {
        (Some(left), Some(right)) => left == right,
        _ => left.canonical_path() == right.canonical_path(),
    }
}

#[cfg(test)]
mod snapshot_invariant_tests {
    use super::*;

    fn id<T: std::str::FromStr>(sequence: u8) -> T
    where
        T::Err: std::fmt::Debug,
    {
        format!("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d00{sequence:02x}")
            .parse()
            .unwrap()
    }

    #[test]
    fn opened_document_rejects_location_already_owned_by_another_document() {
        let project = id::<ProjectId>(1);
        let mut registry = ProjectRegistry::new();
        registry
            .add_project(project, CanonicalPath::new("D:/work/app").unwrap())
            .unwrap();
        let snapshot = ProjectSnapshot::restore(registry, Vec::new()).unwrap();
        let location = ResolvedPath::new(
            CanonicalPath::new("D:/work/app/file.txt").unwrap(),
            Some(slterm_path::FileIdentity { volume: 1, file: 2 }),
        );
        let (snapshot, _) = snapshot
            .with_opened_document(
                project,
                id::<PanelGroupId>(10),
                id::<DocumentId>(20),
                location.clone(),
            )
            .unwrap();
        assert_eq!(
            snapshot.with_opened_document(
                project,
                id::<PanelGroupId>(10),
                id::<DocumentId>(21),
                location
            ),
            Err(ProjectCommandError::Snapshot(
                ProjectSnapshotError::DocumentLocationConflict(id::<DocumentId>(21))
            ))
        );
    }
}
