//! 有序项目集合与活跃项目的纯领域模型。

use std::collections::BTreeSet;

use slterm_path::CanonicalPath;

use std::fmt;

use crate::{PanelGroupId, ProjectId, ProjectLayout};

/// 项目根在当前工作区的可用状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectRootStatus {
    Ready,
    Inaccessible,
    RelocationRequired,
}

/// 一个项目及其独立布局；根路径不是项目身份。
#[derive(Clone, Debug, PartialEq)]
pub struct Project {
    id: ProjectId,
    root: CanonicalPath,
    display_name: String,
    layout: ProjectLayout,
    root_status: ProjectRootStatus,
}

impl Project {
    pub const fn id(&self) -> ProjectId {
        self.id
    }

    pub fn root(&self) -> &CanonicalPath {
        &self.root
    }

    pub fn display_name(&self) -> &str {
        &self.display_name
    }

    pub const fn layout(&self) -> &ProjectLayout {
        &self.layout
    }

    pub const fn root_status(&self) -> ProjectRootStatus {
        self.root_status
    }

    pub fn restore(
        id: ProjectId,
        root: CanonicalPath,
        display_name: String,
        layout: ProjectLayout,
        root_status: ProjectRootStatus,
    ) -> Result<Self, ProjectRegistryError> {
        // 默认目录名及其消歧后缀可超过重命名输入上限，持久恢复不得拒读。
        if display_name.trim().is_empty() {
            return Err(ProjectRegistryError::EmptyName);
        }
        if layout.project_id() != id {
            return Err(ProjectRegistryError::LayoutProjectMismatch);
        }
        Ok(Self {
            id,
            root,
            display_name,
            layout,
            root_status,
        })
    }
}

/// 添加项目的结果：重复根只聚焦既有项目。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddProjectOutcome {
    Added(ProjectId),
    Existing(ProjectId),
}

/// 项目注册命令错误。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectRegistryError {
    DuplicateProject,
    DuplicateRoot(ProjectId),
    DuplicateDisplayName(ProjectId),
    DuplicatePanelGroup(PanelGroupId),
    ProjectNotFound,
    EmptyName,
    NameTooLong,
    InvalidProjectIndex,
    LayoutProjectMismatch,
}

impl fmt::Display for ProjectRegistryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{self:?}")
    }
}

impl std::error::Error for ProjectRegistryError {}

/// 事务式布局编辑失败：注册表校验错误或闭包编辑错误，均不改变原注册表。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectLayoutEditError<E> {
    Registry(ProjectRegistryError),
    Edit(E),
}

impl<E: fmt::Display> fmt::Display for ProjectLayoutEditError<E> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Registry(error) => error.fmt(formatter),
            Self::Edit(error) => error.fmt(formatter),
        }
    }
}

impl<E: fmt::Debug + fmt::Display> std::error::Error for ProjectLayoutEditError<E> {}

impl<E> From<ProjectRegistryError> for ProjectLayoutEditError<E> {
    fn from(error: ProjectRegistryError) -> Self {
        Self::Registry(error)
    }
}

/// 按导航顺序保存全部项目；存在项目时恰好一个活跃项目。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProjectRegistry {
    projects: Vec<Project>,
    active: Option<ProjectId>,
}

impl ProjectRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn restore(
        projects: Vec<Project>,
        active: Option<ProjectId>,
    ) -> Result<Self, ProjectRegistryError> {
        let registry = Self { projects, active };
        registry.validate()?;
        Ok(registry)
    }

    /// 校验跨项目身份、组身份与活跃关系；布局可变入口返回后须重新校验。
    pub fn validate(&self) -> Result<(), ProjectRegistryError> {
        let mut panel_groups = BTreeSet::new();
        for (index, project) in self.projects.iter().enumerate() {
            if project.layout.project_id() != project.id {
                return Err(ProjectRegistryError::LayoutProjectMismatch);
            }
            if project.display_name.trim().is_empty() {
                return Err(ProjectRegistryError::EmptyName);
            }
            if self.projects[..index]
                .iter()
                .any(|existing| existing.id == project.id)
            {
                return Err(ProjectRegistryError::DuplicateProject);
            }
            if let Some(existing) = self.projects[..index]
                .iter()
                .find(|existing| existing.root == project.root)
            {
                return Err(ProjectRegistryError::DuplicateRoot(existing.id));
            }
            if let Some(existing) = self.projects[..index]
                .iter()
                .find(|existing| display_names_equal(&existing.display_name, &project.display_name))
            {
                return Err(ProjectRegistryError::DuplicateDisplayName(existing.id));
            }
            for group_id in project.layout.group_ids() {
                if !panel_groups.insert(group_id) {
                    return Err(ProjectRegistryError::DuplicatePanelGroup(group_id));
                }
            }
        }
        let active_is_valid = match self.active {
            Some(id) => self.projects.iter().any(|project| project.id == id),
            None => self.projects.is_empty(),
        };
        if !active_is_valid {
            return Err(ProjectRegistryError::ProjectNotFound);
        }
        Ok(())
    }

    pub fn projects(&self) -> &[Project] {
        &self.projects
    }

    pub fn project(&self, id: ProjectId) -> Option<&Project> {
        self.projects.iter().find(|project| project.id == id)
    }

    #[cfg(test)]
    pub(crate) fn force_layout_mut_for_test(&mut self, id: ProjectId) -> &mut ProjectLayout {
        self.projects
            .iter_mut()
            .find(|project| project.id == id)
            .map(|project| &mut project.layout)
            .expect("测试项目必须存在")
    }

    /// 事务式编辑项目布局：在候选注册表上执行并重新校验全局唯一性，失败不改态。
    pub fn edit_layout<T, E>(
        &mut self,
        id: ProjectId,
        edit: impl FnOnce(&mut ProjectLayout) -> Result<T, E>,
    ) -> Result<T, ProjectLayoutEditError<E>> {
        let mut candidate = self.clone();
        let layout = candidate
            .projects
            .iter_mut()
            .find(|project| project.id == id)
            .map(|project| &mut project.layout)
            .ok_or(ProjectLayoutEditError::Registry(
                ProjectRegistryError::ProjectNotFound,
            ))?;
        let value = edit(layout).map_err(ProjectLayoutEditError::Edit)?;
        candidate
            .validate()
            .map_err(ProjectLayoutEditError::Registry)?;
        *self = candidate;
        Ok(value)
    }

    pub const fn active(&self) -> Option<ProjectId> {
        self.active
    }

    pub fn activate_project(&mut self, id: ProjectId) -> Result<(), ProjectRegistryError> {
        if !self.projects.iter().any(|project| project.id == id) {
            return Err(ProjectRegistryError::ProjectNotFound);
        }
        self.active = Some(id);
        Ok(())
    }

    pub fn set_root_status(
        &mut self,
        id: ProjectId,
        status: ProjectRootStatus,
    ) -> Result<(), ProjectRegistryError> {
        let project = self
            .projects
            .iter_mut()
            .find(|project| project.id == id)
            .ok_or(ProjectRegistryError::ProjectNotFound)?;
        project.root_status = status;
        Ok(())
    }

    pub fn remove_project(&mut self, id: ProjectId) -> Result<Project, ProjectRegistryError> {
        let index = self
            .projects
            .iter()
            .position(|project| project.id == id)
            .ok_or(ProjectRegistryError::ProjectNotFound)?;
        let removed = self.projects.remove(index);
        if self.active == Some(id) {
            self.active = self
                .projects
                .get(index)
                .or_else(|| {
                    index
                        .checked_sub(1)
                        .and_then(|previous| self.projects.get(previous))
                })
                .map(|project| project.id);
        }
        Ok(removed)
    }

    pub fn rename_project(
        &mut self,
        id: ProjectId,
        name: &str,
    ) -> Result<(), ProjectRegistryError> {
        if !self.projects.iter().any(|project| project.id == id) {
            return Err(ProjectRegistryError::ProjectNotFound);
        }
        let name = name.trim();
        validate_display_name(name)?;
        if let Some(existing) = self
            .projects
            .iter()
            .find(|project| project.id != id && display_names_equal(&project.display_name, name))
        {
            return Err(ProjectRegistryError::DuplicateDisplayName(existing.id));
        }
        let project = self
            .projects
            .iter_mut()
            .find(|project| project.id == id)
            .expect("项目存在性已在上方校验");
        project.display_name = name.to_owned();
        Ok(())
    }

    pub fn move_project(
        &mut self,
        id: ProjectId,
        new_index: usize,
    ) -> Result<(), ProjectRegistryError> {
        let old_index = self
            .projects
            .iter()
            .position(|project| project.id == id)
            .ok_or(ProjectRegistryError::ProjectNotFound)?;
        if new_index >= self.projects.len() {
            return Err(ProjectRegistryError::InvalidProjectIndex);
        }
        if old_index != new_index {
            let project = self.projects.remove(old_index);
            self.projects.insert(new_index, project);
        }
        Ok(())
    }

    pub fn relocate_project(
        &mut self,
        id: ProjectId,
        new_root: CanonicalPath,
    ) -> Result<(), ProjectRegistryError> {
        let index = self
            .projects
            .iter()
            .position(|project| project.id == id)
            .ok_or(ProjectRegistryError::ProjectNotFound)?;
        if self.projects[index].root == new_root {
            self.projects[index].root_status = ProjectRootStatus::Ready;
            return Ok(());
        }
        if let Some(existing) = self
            .projects
            .iter()
            .find(|project| project.id != id && project.root == new_root)
        {
            return Err(ProjectRegistryError::DuplicateRoot(existing.id));
        }
        self.projects[index].root = new_root;
        self.projects[index].root_status = ProjectRootStatus::Ready;
        Ok(())
    }

    pub fn add_project(
        &mut self,
        id: ProjectId,
        root: CanonicalPath,
    ) -> Result<AddProjectOutcome, ProjectRegistryError> {
        if let Some(existing) = self.projects.iter().find(|project| project.id == id) {
            if existing.root != root {
                return Err(ProjectRegistryError::DuplicateProject);
            }
            self.active = Some(existing.id);
            return Ok(AddProjectOutcome::Existing(existing.id));
        }
        if let Some(existing) = self.projects.iter().find(|project| project.root == root) {
            self.active = Some(existing.id);
            return Ok(AddProjectOutcome::Existing(existing.id));
        }
        let base_name = root
            .as_path()
            .file_name()
            .unwrap_or_else(|| root.as_path().as_os_str())
            .to_string_lossy()
            .into_owned();
        if base_name.trim().is_empty() {
            return Err(ProjectRegistryError::EmptyName);
        }
        let mut display_name = base_name.clone();
        let mut suffix = 2_u32;
        while self
            .projects
            .iter()
            .any(|project| display_names_equal(&project.display_name, &display_name))
        {
            display_name = format!("{base_name} ({suffix})");
            suffix = suffix.checked_add(1).expect("项目重名序号耗尽");
        }
        self.projects.push(Project {
            id,
            root,
            display_name,
            layout: ProjectLayout::empty(id),
            root_status: ProjectRootStatus::Ready,
        });
        self.active = Some(id);
        Ok(AddProjectOutcome::Added(id))
    }
}

fn display_names_equal(left: &str, right: &str) -> bool {
    left.to_lowercase() == right.to_lowercase()
}

fn validate_display_name(name: &str) -> Result<(), ProjectRegistryError> {
    if name.trim().is_empty() {
        return Err(ProjectRegistryError::EmptyName);
    }
    if name.chars().count() > 80 {
        return Err(ProjectRegistryError::NameTooLong);
    }
    Ok(())
}

#[cfg(test)]
mod invariant_regression_tests {
    use std::str::FromStr;

    use super::*;
    use crate::{PanelGroup, ViewKey};

    fn project_id(sequence: u8) -> ProjectId {
        format!("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d00{sequence:02x}")
            .parse()
            .unwrap()
    }

    #[test]
    fn validate_rejects_layout_belonging_to_another_project() {
        let mut registry = ProjectRegistry::new();
        let first = project_id(1);
        let second = project_id(2);
        registry
            .add_project(first, CanonicalPath::new("D:/work/a").unwrap())
            .unwrap();
        registry
            .add_project(second, CanonicalPath::new("D:/work/b").unwrap())
            .unwrap();
        let error = registry
            .edit_layout(first, |layout| {
                *layout = ProjectLayout::empty(second);
                Ok::<(), ()>(())
            })
            .unwrap_err();
        assert_eq!(
            error,
            ProjectLayoutEditError::Registry(ProjectRegistryError::LayoutProjectMismatch)
        );
        assert_eq!(
            registry.project(first).unwrap().layout().project_id(),
            first
        );
    }

    #[test]
    fn edit_layout_rejects_cross_project_duplicate_group_and_rolls_back() {
        let mut registry = ProjectRegistry::new();
        let first = project_id(1);
        let second = project_id(2);
        registry
            .add_project(first, CanonicalPath::new("D:/work/a").unwrap())
            .unwrap();
        registry
            .add_project(second, CanonicalPath::new("D:/work/b").unwrap())
            .unwrap();
        let shared_group = PanelGroupId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0c01").unwrap();
        let view_for = |project: ProjectId, sequence: u8| ViewKey::Terminal {
            project_id: project,
            terminal_id: format!("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0b{sequence:02x}")
                .parse()
                .unwrap(),
        };
        let first_view = view_for(first, 1);
        let first_group = PanelGroup::new(vec![first_view.clone()], first_view).unwrap();
        registry
            .edit_layout(first, |layout| {
                layout.open_first_group(shared_group, first_group)
            })
            .unwrap();
        let before = registry.clone();
        let second_view = view_for(second, 2);
        let second_group = PanelGroup::new(vec![second_view.clone()], second_view).unwrap();
        let error = registry
            .edit_layout(second, |layout| {
                layout.open_first_group(shared_group, second_group)
            })
            .unwrap_err();
        assert_eq!(
            error,
            ProjectLayoutEditError::Registry(ProjectRegistryError::DuplicatePanelGroup(
                shared_group
            ))
        );
        assert_eq!(registry, before, "拒绝的布局编辑不得部分改态");
    }

    #[test]
    fn add_project_rejects_blank_derived_display_name() {
        let mut registry = ProjectRegistry::new();
        let root = CanonicalPath::new("D:/work/   ").unwrap();
        assert_eq!(
            registry.add_project(project_id(1), root),
            Err(ProjectRegistryError::EmptyName)
        );
        assert!(registry.projects().is_empty());
    }
}
