//! 项目聚合、活跃项与规范布局的单点存取；快照整体编码为规范 JSON。

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use slterm_agents::AgentSession;
use slterm_document::DocumentId;
use slterm_path::{CanonicalPath, FileIdentity, ResolvedPath};
use slterm_workspace::{
    LayoutDtoError, Project, ProjectId, ProjectLayout, ProjectRegistry, ProjectRegistryError,
    ProjectRootStatus, ProjectSnapshot, ProjectSnapshotError, RunIntent, TerminalId,
    TerminalMetadata, TerminalRecord, ViewKey,
};

use super::database::DatabaseError;
use super::workspace::{WorkspaceDatabase, WorkspaceState};

/// 项目聚合读写失败；不向展示层暴露路径或布局正文。
#[derive(Debug)]
pub(crate) enum ProjectStoreError {
    Project(ProjectRegistryError),
    Snapshot(ProjectSnapshotError),
    Layout(LayoutDtoError),
    CorruptRecord,
    RevisionExhausted,
    Database(DatabaseError),
}

impl fmt::Display for ProjectStoreError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Project(_) => "项目聚合持久记录不一致",
            Self::Snapshot(_) => "项目快照持久记录不一致",
            Self::Layout(error) => return fmt::Display::fmt(error, formatter),
            Self::CorruptRecord => "项目聚合持久记录不一致",
            Self::RevisionExhausted => "项目布局 revision 已耗尽",
            Self::Database(_) => "项目聚合数据库操作失败",
        })
    }
}

impl std::error::Error for ProjectStoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Project(_) | Self::CorruptRecord | Self::RevisionExhausted => None,
            Self::Snapshot(error) => Some(error),
            Self::Layout(error) => Some(error),
            Self::Database(error) => Some(error),
        }
    }
}

impl From<ProjectRegistryError> for ProjectStoreError {
    fn from(error: ProjectRegistryError) -> Self {
        Self::Project(error)
    }
}

impl From<ProjectSnapshotError> for ProjectStoreError {
    fn from(error: ProjectSnapshotError) -> Self {
        Self::Snapshot(error)
    }
}

impl From<LayoutDtoError> for ProjectStoreError {
    fn from(error: LayoutDtoError) -> Self {
        Self::Layout(error)
    }
}

impl From<DatabaseError> for ProjectStoreError {
    fn from(error: DatabaseError) -> Self {
        Self::Database(error)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SnapshotDto {
    version: u64,
    active: Option<String>,
    projects: Vec<ProjectDto>,
    terminals: Vec<TerminalDto>,
    documents: Vec<DocumentDto>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectDto {
    id: String,
    root: String,
    display_name: String,
    root_status: String,
    layout_json: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TerminalDto {
    id: String,
    project_id: String,
    cwd: String,
    shell: String,
    custom_title: Option<String>,
    agent: Option<AgentDto>,
    run_intent: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AgentDto {
    source: String,
    session_id: Option<String>,
    session_file: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DocumentDto {
    id: String,
    location_json: String,
    identity_json: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DocumentLocationDto {
    version: u64,
    path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DocumentIdentityDto {
    version: u64,
    volume: u64,
    file: String,
}

/// 事务前完成全部输入校验与无损编码，写盘阶段只消费已准备数据。
pub(super) struct PreparedProjectSnapshot {
    snapshot_json: String,
}

impl PreparedProjectSnapshot {
    pub(super) fn new(snapshot: &ProjectSnapshot) -> Result<Self, ProjectStoreError> {
        snapshot.validate()?;
        let registry = snapshot.registry();
        let projects = registry
            .projects()
            .iter()
            .map(encode_project)
            .collect::<Result<Vec<_>, _>>()?;
        let mut terminals = snapshot
            .terminals()
            .map(encode_terminal)
            .collect::<Result<Vec<_>, _>>()?;
        terminals.sort_by(|left, right| left.id.cmp(&right.id));
        let mut documents = snapshot
            .documents()
            .map(|(id, location)| encode_document(id, location))
            .collect::<Result<Vec<_>, _>>()?;
        documents.sort_by(|left, right| left.id.cmp(&right.id));
        let dto = SnapshotDto {
            version: 1,
            active: registry.active().map(|id| id.to_string()),
            projects,
            terminals,
            documents,
        };
        let snapshot_json =
            serde_json::to_string(&dto).map_err(|_| ProjectStoreError::CorruptRecord)?;
        Ok(Self { snapshot_json })
    }

    pub(super) fn json(&self) -> &str {
        &self.snapshot_json
    }
}

fn encode_project(project: &Project) -> Result<ProjectDto, ProjectStoreError> {
    Ok(ProjectDto {
        id: project.id().to_string(),
        root: project
            .root()
            .as_path()
            .to_str()
            .ok_or(ProjectStoreError::CorruptRecord)?
            .to_owned(),
        display_name: project.display_name().to_owned(),
        root_status: encode_root_status(project.root_status()).to_owned(),
        layout_json: project.layout().to_canonical_json()?,
    })
}

fn encode_terminal(record: &TerminalRecord) -> Result<TerminalDto, ProjectStoreError> {
    Ok(TerminalDto {
        id: record.id().to_string(),
        project_id: record.project_id().to_string(),
        cwd: record
            .cwd()
            .as_path()
            .to_str()
            .ok_or(ProjectStoreError::CorruptRecord)?
            .to_owned(),
        shell: record
            .shell()
            .as_path()
            .to_str()
            .ok_or(ProjectStoreError::CorruptRecord)?
            .to_owned(),
        custom_title: record.custom_title().map(str::to_owned),
        agent: record.agent().map(|agent| AgentDto {
            source: agent.source.clone(),
            session_id: agent.session_id.clone(),
            session_file: agent.session_file.clone(),
        }),
        run_intent: match record.run_intent() {
            RunIntent::Launch => "launch".to_owned(),
            RunIntent::Exited => "exited".to_owned(),
        },
    })
}

fn encode_document(
    id: DocumentId,
    location: &ResolvedPath,
) -> Result<DocumentDto, ProjectStoreError> {
    let path = location
        .canonical_path()
        .as_path()
        .to_str()
        .ok_or(ProjectStoreError::CorruptRecord)?;
    let location_json = serde_json::to_string(&BTreeMap::from([
        ("path", serde_json::Value::String(path.to_owned())),
        ("version", serde_json::Value::from(1)),
    ]))
    .map_err(|_| ProjectStoreError::CorruptRecord)?;
    let identity_json = location
        .file_identity()
        .map(|identity| {
            serde_json::to_string(&BTreeMap::from([
                ("file", serde_json::Value::String(identity.file.to_string())),
                ("version", serde_json::Value::from(1)),
                ("volume", serde_json::Value::from(identity.volume)),
            ]))
            .map_err(|_| ProjectStoreError::CorruptRecord)
        })
        .transpose()?;
    Ok(DocumentDto {
        id: id.to_string(),
        location_json,
        identity_json,
    })
}

pub(super) fn decode_snapshot(json: Option<&str>) -> Result<ProjectSnapshot, ProjectStoreError> {
    let (registry, terminals, documents) = decode_snapshot_parts(json)?;
    Ok(ProjectSnapshot::restore_with_documents(
        registry, terminals, documents,
    )?)
}

pub(super) fn decode_snapshot_parts(
    json: Option<&str>,
) -> Result<DecodedProjectSnapshot, ProjectStoreError> {
    let Some(json) = json else {
        return Ok((ProjectRegistry::new(), Vec::new(), Vec::new()));
    };
    let dto: SnapshotDto =
        serde_json::from_str(json).map_err(|_| ProjectStoreError::CorruptRecord)?;
    if dto.version != 1 {
        return Err(ProjectStoreError::CorruptRecord);
    }
    let mut projects = Vec::with_capacity(dto.projects.len());
    for project in dto.projects {
        let id = ProjectId::from_str(&project.id).map_err(|_| ProjectStoreError::CorruptRecord)?;
        let layout = ProjectLayout::from_canonical_json_lossy(&project.layout_json)?;
        let root =
            CanonicalPath::new(project.root).map_err(|_| ProjectStoreError::CorruptRecord)?;
        projects.push(Project::restore(
            id,
            root,
            project.display_name,
            layout,
            decode_root_status(&project.root_status)?,
        )?);
    }
    let active = dto
        .active
        .map(|id| ProjectId::from_str(&id).map_err(|_| ProjectStoreError::CorruptRecord))
        .transpose()?
        .or_else(|| projects.first().map(Project::id));
    let registry = ProjectRegistry::restore(projects, active)?;
    let terminals = dto
        .terminals
        .into_iter()
        .map(decode_terminal)
        .collect::<Result<Vec<_>, _>>()?;
    let documents = dto
        .documents
        .into_iter()
        .map(decode_document)
        .collect::<Result<Vec<_>, _>>()?;
    Ok((registry, terminals, documents))
}

fn decode_terminal(dto: TerminalDto) -> Result<TerminalRecord, ProjectStoreError> {
    let id = TerminalId::from_str(&dto.id).map_err(|_| ProjectStoreError::CorruptRecord)?;
    let project_id =
        ProjectId::from_str(&dto.project_id).map_err(|_| ProjectStoreError::CorruptRecord)?;
    let cwd = CanonicalPath::new(dto.cwd).map_err(|_| ProjectStoreError::CorruptRecord)?;
    let shell = CanonicalPath::new(dto.shell).map_err(|_| ProjectStoreError::CorruptRecord)?;
    let run_intent = match dto.run_intent.as_str() {
        "launch" => RunIntent::Launch,
        "exited" => RunIntent::Exited,
        _ => return Err(ProjectStoreError::CorruptRecord),
    };
    let agent = dto.agent.map(|agent| AgentSession {
        source: agent.source,
        session_id: agent.session_id,
        session_file: agent.session_file,
    });
    TerminalRecord::new(
        id,
        project_id,
        cwd,
        shell,
        TerminalMetadata::new(dto.custom_title, agent),
        run_intent,
    )
    .map_err(|_| ProjectStoreError::CorruptRecord)
}

fn decode_document(dto: DocumentDto) -> Result<(DocumentId, ResolvedPath), ProjectStoreError> {
    let id = DocumentId::from_str(&dto.id).map_err(|_| ProjectStoreError::CorruptRecord)?;
    let location: DocumentLocationDto =
        serde_json::from_str(&dto.location_json).map_err(|_| ProjectStoreError::CorruptRecord)?;
    if location.version != 1 {
        return Err(ProjectStoreError::CorruptRecord);
    }
    let path = CanonicalPath::new(location.path).map_err(|_| ProjectStoreError::CorruptRecord)?;
    let identity = dto
        .identity_json
        .map(|text| {
            let identity: DocumentIdentityDto =
                serde_json::from_str(&text).map_err(|_| ProjectStoreError::CorruptRecord)?;
            if identity.version != 1 {
                return Err(ProjectStoreError::CorruptRecord);
            }
            let file = identity
                .file
                .parse::<u128>()
                .map_err(|_| ProjectStoreError::CorruptRecord)?;
            if identity.file != file.to_string() {
                return Err(ProjectStoreError::CorruptRecord);
            }
            Ok(FileIdentity {
                volume: identity.volume,
                file,
            })
        })
        .transpose()?;
    Ok((id, ResolvedPath::new(path, identity)))
}

impl WorkspaceDatabase {
    /// 保存格式校验后的完整项目快照；未完成关闭项目的既有事实继续保留。
    pub(crate) fn save_project_snapshot(
        &mut self,
        snapshot: &ProjectSnapshot,
    ) -> Result<(), ProjectStoreError> {
        let prepared = PreparedProjectSnapshot::new(snapshot)?;
        self.transact(|state| save_snapshot_in_state(state, snapshot, &prepared, None))
    }

    /// 读取普通项目快照；未完成关闭的目标项目不进入运行布局。
    pub(crate) fn load_project_snapshot(&mut self) -> Result<ProjectSnapshot, ProjectStoreError> {
        let (registry, terminals, documents) =
            decode_snapshot_parts(self.state.snapshot_json.as_deref())?;
        let excluded = unfinished_project_close_ids(&self.state)?;
        exclude_unfinished_projects(registry, terminals, documents, &excluded)
    }

    /// 启动恢复读取完整快照，再确定性归一失效引用。
    pub(crate) fn recover_project_snapshot(
        &mut self,
    ) -> Result<ProjectSnapshot, ProjectStoreError> {
        let (registry, terminals, documents) =
            decode_snapshot_parts(self.state.snapshot_json.as_deref())?;
        let excluded = unfinished_project_close_ids(&self.state)?;
        let (registry, terminals, documents) =
            exclude_unfinished_project_facts(registry, terminals, documents, &excluded)?;
        Ok(ProjectSnapshot::recover_with_documents(
            registry, terminals, documents,
        )?)
    }
}

/// 存储态中的完整快照；测试与关闭清理共享同一解码。
pub(super) fn stored_snapshot(
    state: &WorkspaceState,
) -> Result<ProjectSnapshot, ProjectStoreError> {
    let (registry, terminals, documents) = decode_snapshot_parts(state.snapshot_json.as_deref())?;
    Ok(ProjectSnapshot::recover_with_documents(
        registry, terminals, documents,
    )?)
}

/// 在事务内保存快照并保留未完成关闭项目及显式指定项目。
pub(super) fn save_snapshot_in_state(
    state: &mut WorkspaceState,
    snapshot: &ProjectSnapshot,
    prepared: &PreparedProjectSnapshot,
    retained_project: Option<ProjectId>,
) -> Result<(), ProjectStoreError> {
    let (_, stored_terminals, _) = decode_snapshot_parts(state.snapshot_json.as_deref())?;
    for terminal in snapshot.terminals() {
        if let Some(previous) = stored_terminals
            .iter()
            .find(|previous| previous.id() == terminal.id())
            && previous.project_id() != terminal.project_id()
        {
            return Err(ProjectStoreError::CorruptRecord);
        }
    }
    let mut retained_projects = unfinished_project_close_ids(state)?;
    if let Some(project_id) = retained_project {
        retained_projects.insert(project_id);
    }
    if snapshot
        .registry()
        .projects()
        .iter()
        .any(|project| retained_projects.contains(&project.id()))
    {
        return Err(ProjectStoreError::CorruptRecord);
    }
    if retained_projects.is_empty() {
        state.snapshot_json = Some(prepared.json().to_owned());
        return Ok(());
    }
    let stored = stored_snapshot(state)?;
    let merged = merge_retained_projects(snapshot, &stored, &retained_projects)?;
    state.snapshot_json = Some(PreparedProjectSnapshot::new(&merged)?.snapshot_json);
    Ok(())
}

fn merge_retained_projects(
    snapshot: &ProjectSnapshot,
    stored: &ProjectSnapshot,
    retained: &BTreeSet<ProjectId>,
) -> Result<ProjectSnapshot, ProjectStoreError> {
    let mut projects = snapshot.registry().projects().to_vec();
    let mut retained_terminals = Vec::new();
    let mut retained_documents = BTreeSet::new();
    for project in stored.registry().projects() {
        if !retained.contains(&project.id()) {
            continue;
        }
        retained_documents.extend(document_ids_for(project.layout()));
        retained_terminals.extend(
            stored
                .terminals()
                .filter(|terminal| terminal.project_id() == project.id())
                .cloned(),
        );
        projects.push(project.clone());
    }
    let active = snapshot.registry().active().or_else(|| {
        stored
            .registry()
            .active()
            .filter(|id| retained.contains(id))
            .or_else(|| projects.first().map(Project::id))
    });
    let registry = ProjectRegistry::restore(projects, active)?;
    let mut terminals = snapshot.terminals().cloned().collect::<Vec<_>>();
    let existing = terminals
        .iter()
        .map(|terminal| terminal.id())
        .collect::<BTreeSet<_>>();
    terminals.extend(
        retained_terminals
            .into_iter()
            .filter(|terminal| !existing.contains(&terminal.id())),
    );
    let mut documents = snapshot
        .documents()
        .map(|(id, location)| (id, location.clone()))
        .collect::<Vec<_>>();
    let existing_documents = documents.iter().map(|(id, _)| *id).collect::<BTreeSet<_>>();
    documents.extend(
        stored
            .documents()
            .filter(|(id, _)| retained_documents.contains(id) && !existing_documents.contains(id))
            .map(|(id, location)| (id, location.clone())),
    );
    Ok(ProjectSnapshot::restore_with_documents(
        registry, terminals, documents,
    )?)
}

fn document_ids_for(layout: &ProjectLayout) -> BTreeSet<DocumentId> {
    layout
        .view_keys()
        .into_iter()
        .filter_map(|view| match view {
            ViewKey::Editor { document_id, .. }
            | ViewKey::Markdown { document_id, .. }
            | ViewKey::Diff { document_id, .. } => Some(document_id),
            _ => None,
        })
        .collect()
}

fn unfinished_project_close_ids(
    state: &WorkspaceState,
) -> Result<BTreeSet<ProjectId>, ProjectStoreError> {
    let mut ids = BTreeSet::new();
    for intent in state.close_intents.values() {
        if intent.scope != "project"
            || matches!(intent.commit_status.as_str(), "collected" | "completed")
        {
            continue;
        }
        let id = intent
            .project_id
            .as_deref()
            .ok_or(ProjectStoreError::CorruptRecord)?;
        ids.insert(ProjectId::from_str(id).map_err(|_| ProjectStoreError::CorruptRecord)?);
    }
    Ok(ids)
}

fn exclude_unfinished_projects(
    registry: ProjectRegistry,
    terminals: Vec<TerminalRecord>,
    documents: Vec<(DocumentId, ResolvedPath)>,
    excluded: &BTreeSet<ProjectId>,
) -> Result<ProjectSnapshot, ProjectStoreError> {
    let (registry, terminals, documents) =
        exclude_unfinished_project_facts(registry, terminals, documents, excluded)?;
    Ok(ProjectSnapshot::restore_with_documents(
        registry, terminals, documents,
    )?)
}

/// 从启动事实中剔除未完成关闭项目及其独占 Document；保留仍被其他项目引用的共享正文。
fn exclude_unfinished_project_facts(
    registry: ProjectRegistry,
    terminals: Vec<TerminalRecord>,
    documents: Vec<(DocumentId, ResolvedPath)>,
    excluded: &BTreeSet<ProjectId>,
) -> Result<DecodedProjectSnapshot, ProjectStoreError> {
    if excluded.is_empty() {
        return Ok((registry, terminals, documents));
    }
    let mut excluded_documents = BTreeSet::new();
    let mut kept = Vec::new();
    for project in registry.projects() {
        if excluded.contains(&project.id()) {
            excluded_documents.extend(document_ids_for(project.layout()));
        } else {
            kept.push(project.clone());
        }
    }
    let remaining_documents = kept
        .iter()
        .flat_map(|project| document_ids_for(project.layout()))
        .collect::<BTreeSet<_>>();
    let active = registry
        .active()
        .filter(|id| kept.iter().any(|project| project.id() == *id))
        .or_else(|| kept.first().map(Project::id));
    let registry = ProjectRegistry::restore(kept, active)?;
    let terminals = terminals
        .into_iter()
        .filter(|terminal| !excluded.contains(&terminal.project_id()))
        .collect();
    let documents = documents
        .into_iter()
        .filter(|(id, _)| !excluded_documents.contains(id) || remaining_documents.contains(id))
        .collect();
    Ok((registry, terminals, documents))
}

type DecodedProjectSnapshot = (
    ProjectRegistry,
    Vec<TerminalRecord>,
    Vec<(DocumentId, ResolvedPath)>,
);

const fn encode_root_status(status: ProjectRootStatus) -> &'static str {
    match status {
        ProjectRootStatus::Ready => "ready",
        ProjectRootStatus::Inaccessible => "inaccessible",
        ProjectRootStatus::RelocationRequired => "relocation_required",
    }
}

fn decode_root_status(status: &str) -> Result<ProjectRootStatus, ProjectStoreError> {
    match status {
        "ready" => Ok(ProjectRootStatus::Ready),
        "inaccessible" => Ok(ProjectRootStatus::Inaccessible),
        "relocation_required" => Ok(ProjectRootStatus::RelocationRequired),
        _ => Err(ProjectStoreError::CorruptRecord),
    }
}

#[cfg(test)]
#[path = "project_tests.rs"]
mod project_tests;
