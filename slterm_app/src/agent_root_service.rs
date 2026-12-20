//! 自定义 AgentRoot 注册表：真实目录查重、能力查询、改路径与撤权。
//!
//! 词法路径只用于定位；是否重复根按真实目录解析结果判定。删除根只撤销
//! 登记与授权，不触碰磁盘，也不影响既有 Document 与 PTY。
//!
//! 服务含阻塞 I/O，只在后台调用；本模块不启动线程、不持有 GPUI 实体。

use std::path::Path;
use std::sync::Arc;

use slterm_path::CanonicalPath;
use slterm_settings::{
    AgentRoot, AgentRootId, AgentRootsDecoded, RawSettings, UnresolvedAgentRoot,
};

use crate::platform::project_paths::ProjectPathResolver;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AgentRootRegistryError {
    /// 同一真实目录已登记为另一个根（返回既有根身份）。
    DuplicateRealPath(AgentRootId),
    /// 真实目录已由内置根占用；内置根没有可返回的自定义身份。
    DuplicateBuiltin,
    /// 身份已被占用。
    DuplicateIdentity,
    UnknownRoot,
    Unresolved,
}

/// 改路径回执：调用方据此清理旧根专属分区并重绑新根。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AgentRootPathChange {
    pub(crate) revoked: AgentRootId,
    pub(crate) registered: AgentRootId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AgentRootLoadError {
    Io,
    /// 段结构或元素非法：不得当作空配置。
    Invalid,
}

/// 自定义根读取（生产设置路径）。
pub(crate) fn load_agent_roots() -> Result<Vec<AgentRoot>, AgentRootLoadError> {
    let loaded = crate::settings_store::load_settings().map_err(|_| AgentRootLoadError::Io)?;
    decode_agent_roots(
        loaded
            .data
            .external_segment(slterm_settings::AGENT_ROOTS_SEGMENT),
    )
}

/// 显式路径读取（测试注入与启动恢复共用）。
pub(crate) fn load_agent_roots_at(path: &Path) -> Result<Vec<AgentRoot>, AgentRootLoadError> {
    let loaded =
        crate::settings_store::load_settings_at(path).map_err(|_| AgentRootLoadError::Io)?;
    decode_agent_roots(
        loaded
            .data
            .external_segment(slterm_settings::AGENT_ROOTS_SEGMENT),
    )
}

fn decode_agent_roots(
    segment: Option<&slterm_settings::json::Value>,
) -> Result<Vec<AgentRoot>, AgentRootLoadError> {
    slterm_settings::agent_roots_from_segment(segment).map_err(|_| AgentRootLoadError::Invalid)
}

/// 自定义根宽容读取（生产设置路径）：单条非法保留为未解析项。
pub(crate) fn load_agent_roots_lenient() -> Result<AgentRootsDecoded, AgentRootLoadError> {
    let loaded = crate::settings_store::load_settings().map_err(|_| AgentRootLoadError::Io)?;
    decode_agent_roots_lenient(
        loaded
            .data
            .external_segment(slterm_settings::AGENT_ROOTS_SEGMENT),
    )
}

/// 显式路径宽容读取（测试注入）。
pub(crate) fn load_agent_roots_at_lenient(
    path: &Path,
) -> Result<AgentRootsDecoded, AgentRootLoadError> {
    let loaded =
        crate::settings_store::load_settings_at(path).map_err(|_| AgentRootLoadError::Io)?;
    decode_agent_roots_lenient(
        loaded
            .data
            .external_segment(slterm_settings::AGENT_ROOTS_SEGMENT),
    )
}

fn decode_agent_roots_lenient(
    segment: Option<&slterm_settings::json::Value>,
) -> Result<AgentRootsDecoded, AgentRootLoadError> {
    slterm_settings::agent_roots_from_segment_lenient(segment)
        .map_err(|_| AgentRootLoadError::Invalid)
}

/// 一次完整根快照扫描：目录探测、自定义根宽容读取与真实目录登记。
pub(crate) struct AgentRootsScan {
    pub(crate) dirs: Vec<crate::agent_dirs::AgentGlobalDir>,
    pub(crate) roots: Vec<AgentRoot>,
    /// 内置根写能力；根快照投影、授权构造与设置对话框共用。
    pub(crate) builtin_writes: std::collections::BTreeMap<AgentRootId, bool>,
    /// 解码或身份冲突失败；进入设置页错误区。
    pub(crate) unresolved: Vec<UnresolvedAgentRoot>,
    /// 词法合法但真实目录缺失；只进入「未发现」组，不产生错误提示。
    pub(crate) missing_roots: Vec<AgentRoot>,
    pub(crate) registry: AgentRootRegistry,
    pub(crate) error: Option<AgentRootLoadError>,
}

/// 后台扫描入口：读取设置失败时保留内置根，单条非法不影响其余自定义根。
pub(crate) fn scan_agent_roots() -> AgentRootsScan {
    match crate::settings_store::load_settings() {
        Ok(loaded) => scan_agent_roots_from_raw(&loaded.data, false),
        Err(_) => scan_agent_roots_from_raw(&RawSettings::default(), true),
    }
}

/// 启动快照入口：消费调用方已读取的同一份原始设置，不再触盘。
pub(crate) fn scan_agent_roots_from_raw(raw: &RawSettings, read_failed: bool) -> AgentRootsScan {
    let dirs = crate::agent_dirs::agent_global_dirs();
    scan_agent_roots_with_dirs(dirs, raw, read_failed)
}

fn scan_agent_roots_with_dirs(
    dirs: Vec<crate::agent_dirs::AgentGlobalDir>,
    raw: &RawSettings,
    read_failed: bool,
) -> AgentRootsScan {
    let builtin_writes = slterm_settings::builtin_agent_root_writes_from_segment(
        raw.external_segment(slterm_settings::BUILTIN_AGENT_ROOT_CAPABILITIES_SEGMENT),
    );
    let decoded = if read_failed {
        Err(AgentRootLoadError::Io)
    } else {
        decode_agent_roots_lenient(raw.external_segment(slterm_settings::AGENT_ROOTS_SEGMENT))
    };
    match decoded {
        Ok(decoded) => {
            let (registry, mut unresolved, missing_roots) =
                build_agent_root_registry_with_capabilities(&dirs, &decoded.roots, &builtin_writes);
            unresolved.extend(decoded.unresolved);
            AgentRootsScan {
                dirs,
                roots: decoded.roots,
                builtin_writes,
                unresolved,
                missing_roots,
                registry,
                error: None,
            }
        }
        Err(error) => {
            let (registry, _, _) =
                build_agent_root_registry_with_capabilities(&dirs, &[], &builtin_writes);
            AgentRootsScan {
                dirs,
                roots: Vec::new(),
                builtin_writes,
                unresolved: Vec::new(),
                missing_roots: Vec::new(),
                registry,
                error: Some(error),
            }
        }
    }
}

/// 自定义根保存（生产设置路径）：经统一设置写通道。
pub(crate) fn save_agent_roots(roots: &[AgentRoot]) -> std::io::Result<()> {
    save_agent_roots_preserving(roots, &[])
}

/// 保存有效根并保留无法解析的持久原始条目，编辑无关根不得丢弃它们。
pub(crate) fn save_agent_roots_preserving(
    roots: &[AgentRoot],
    unresolved: &[UnresolvedAgentRoot],
) -> std::io::Result<()> {
    crate::settings_store::save_settings_blocking(&[(
        slterm_settings::AGENT_ROOTS_SEGMENT,
        slterm_settings::agent_roots_to_segment_preserving(roots, unresolved),
    )])
}

/// 显式路径保存（测试注入）。
pub(crate) fn save_agent_roots_at(path: &Path, roots: &[AgentRoot]) -> std::io::Result<()> {
    crate::settings_store::save_settings_blocking_at(
        path,
        &[(
            slterm_settings::AGENT_ROOTS_SEGMENT,
            slterm_settings::agent_roots_to_segment(roots),
        )],
    )
}

/// 内置根写能力读取（生产设置路径）；缺失或非法条目按全关/跳过。
pub(crate) fn load_builtin_agent_root_writes() -> std::collections::BTreeMap<AgentRootId, bool> {
    match crate::settings_store::load_settings() {
        Ok(loaded) => slterm_settings::builtin_agent_root_writes_from_segment(
            loaded
                .data
                .external_segment(slterm_settings::BUILTIN_AGENT_ROOT_CAPABILITIES_SEGMENT),
        ),
        Err(_) => std::collections::BTreeMap::new(),
    }
}

/// 显式路径读取（测试注入与启动恢复共用）。
pub(crate) fn load_builtin_agent_root_writes_at(
    path: &Path,
) -> std::io::Result<std::collections::BTreeMap<AgentRootId, bool>> {
    let loaded = crate::settings_store::load_settings_at(path)?;
    Ok(slterm_settings::builtin_agent_root_writes_from_segment(
        loaded
            .data
            .external_segment(slterm_settings::BUILTIN_AGENT_ROOT_CAPABILITIES_SEGMENT),
    ))
}

/// 内置根写能力保存（生产设置路径）：经统一设置写通道。
pub(crate) fn save_builtin_agent_root_writes(
    writes: &std::collections::BTreeMap<AgentRootId, bool>,
) -> std::io::Result<()> {
    crate::settings_store::save_settings_blocking(&[(
        slterm_settings::BUILTIN_AGENT_ROOT_CAPABILITIES_SEGMENT,
        slterm_settings::builtin_agent_root_writes_to_segment(writes),
    )])
}

/// 显式路径保存（测试注入）。
pub(crate) fn save_builtin_agent_root_writes_at(
    path: &Path,
    writes: &std::collections::BTreeMap<AgentRootId, bool>,
) -> std::io::Result<()> {
    crate::settings_store::save_settings_blocking_at(
        path,
        &[(
            slterm_settings::BUILTIN_AGENT_ROOT_CAPABILITIES_SEGMENT,
            slterm_settings::builtin_agent_root_writes_to_segment(writes),
        )],
    )
}

/// 生产加载：内置与自定义共用同一真实目录查重。无法解析或身份冲突的
/// 自定义根保留为未解析项，已解析根继续登记，不因单条失败清空整组。
pub(crate) fn build_agent_root_registry(
    dirs: &[crate::agent_dirs::AgentGlobalDir],
    roots: &[AgentRoot],
) -> (AgentRootRegistry, Vec<UnresolvedAgentRoot>, Vec<AgentRoot>) {
    build_agent_root_registry_with_capabilities(dirs, roots, &std::collections::BTreeMap::new())
}

/// 生产扫描：内置根写能力随设置段进入同一注册表。
pub(crate) fn build_agent_root_registry_with_capabilities(
    dirs: &[crate::agent_dirs::AgentGlobalDir],
    roots: &[AgentRoot],
    builtin_writes: &std::collections::BTreeMap<AgentRootId, bool>,
) -> (AgentRootRegistry, Vec<UnresolvedAgentRoot>, Vec<AgentRoot>) {
    let mut registry = AgentRootRegistry::new(Arc::new(
        crate::platform::project_paths::SystemProjectPathResolver,
    ));
    for dir in dirs {
        // 内置身份无论目录是否存在都保留全局唯一性，自定义根不得复用。
        registry.reserve_builtin_identity(dir.root_id);
        if !dir.exists {
            // 缺失目录保留展示占位，但不参与真实目录查重或授权。
            continue;
        }
        let Ok(lexical) = CanonicalPath::new(dir.path.clone()) else {
            continue;
        };
        // 内置根之间的真实目录冲突只保留首个；不影响自定义根读取。
        let _ = registry.add_builtin(dir.root_id, dir.display_name.clone(), &lexical);
    }
    registry.set_builtin_capabilities(builtin_writes);
    let mut unresolved = Vec::new();
    let mut missing_roots = Vec::new();
    for root in roots {
        let lexical = match CanonicalPath::new(root.path()) {
            Ok(lexical) => lexical,
            Err(_) => {
                unresolved.push(UnresolvedAgentRoot::from_root(
                    root,
                    slterm_settings::AgentRootError::InvalidPath,
                ));
                continue;
            }
        };
        match registry.register(root.clone(), &lexical) {
            Ok(_) => {}
            // 目录缺失/不可访问是「未发现」，不是配置损坏。
            Err(AgentRootRegistryError::Unresolved) => missing_roots.push(root.clone()),
            Err(_) => unresolved.push(UnresolvedAgentRoot::from_root(
                root,
                slterm_settings::AgentRootError::InvalidPath,
            )),
        }
    }
    (registry, unresolved, missing_roots)
}

/// 编辑面候选根校验：重复类型必须可区分，供设置页给出封闭文案。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AgentRootsValidationError {
    /// 真实目录已由内置根占用。
    DuplicateBuiltin,
    /// 真实目录已登记为另一个自定义根。
    Duplicate,
    /// 路径不可解析或身份非法。
    Invalid,
}

/// 校验通过后的注册表与持久化保留分类：原样保留的缺失／未解析根不生成授权。
pub(crate) struct ValidatedAgentRoots {
    pub(crate) registry: AgentRootRegistry,
    pub(crate) missing_roots: Vec<AgentRoot>,
    pub(crate) unresolved_roots: Vec<UnresolvedAgentRoot>,
}

/// 候选根集合的严格校验：任一根失败即整体拒绝，不返回部分注册表。
pub(crate) fn validate_agent_roots(
    dirs: &[crate::agent_dirs::AgentGlobalDir],
    roots: &[AgentRoot],
) -> Result<AgentRootRegistry, AgentRootsValidationError> {
    validate_agent_roots_tolerant(
        dirs,
        roots,
        &std::collections::BTreeSet::new(),
        &std::collections::BTreeSet::new(),
    )
    .map(|validated| validated.registry)
}

/// 候选根校验：实时探测内置根真实目录；仅放行身份与路径未改动且扫描时
/// 已缺失／未解析的持久根，本轮新增或改路径的缺失根仍拒绝。
pub(crate) fn validate_agent_roots_tolerant(
    dirs: &[crate::agent_dirs::AgentGlobalDir],
    roots: &[AgentRoot],
    preserved_missing: &std::collections::BTreeSet<(AgentRootId, String)>,
    preserved_unresolved: &std::collections::BTreeSet<(AgentRootId, String)>,
) -> Result<ValidatedAgentRoots, AgentRootsValidationError> {
    let mut registry = AgentRootRegistry::new(Arc::new(
        crate::platform::project_paths::SystemProjectPathResolver,
    ));
    for dir in dirs {
        // 存在性每次重新解析，不能信任扫描时的 `exists` 布尔快照；
        // 身份保留不依赖目录是否可解析或是否存在。
        registry.reserve_builtin_identity(dir.root_id);
        let Ok(lexical) = CanonicalPath::new(dir.path.clone()) else {
            continue;
        };
        match registry.add_builtin(dir.root_id, dir.display_name.clone(), &lexical) {
            Ok(_) | Err(AgentRootRegistryError::Unresolved) => {}
            Err(AgentRootRegistryError::DuplicateBuiltin) => {
                return Err(AgentRootsValidationError::DuplicateBuiltin);
            }
            Err(_) => return Err(AgentRootsValidationError::Invalid),
        }
    }
    let mut missing_roots = Vec::new();
    let mut unresolved_roots = Vec::new();
    for root in roots {
        let identity = (root.id(), root.path().to_owned());
        let Ok(lexical) = CanonicalPath::new(root.path()) else {
            if preserved_unresolved.contains(&identity) {
                unresolved_roots.push(UnresolvedAgentRoot::from_root(
                    root,
                    slterm_settings::AgentRootError::InvalidPath,
                ));
                continue;
            }
            return Err(AgentRootsValidationError::Invalid);
        };
        match registry.register(root.clone(), &lexical) {
            Ok(_) => {}
            Err(AgentRootRegistryError::Unresolved) if preserved_missing.contains(&identity) => {
                missing_roots.push(root.clone());
            }
            Err(AgentRootRegistryError::DuplicateBuiltin) => {
                return Err(AgentRootsValidationError::DuplicateBuiltin);
            }
            Err(
                AgentRootRegistryError::DuplicateRealPath(_)
                | AgentRootRegistryError::DuplicateIdentity,
            ) if preserved_unresolved.contains(&identity) => {
                unresolved_roots.push(UnresolvedAgentRoot::from_root(
                    root,
                    slterm_settings::AgentRootError::DuplicateIdentity,
                ));
            }
            Err(
                AgentRootRegistryError::DuplicateRealPath(_)
                | AgentRootRegistryError::DuplicateIdentity,
            ) => return Err(AgentRootsValidationError::Duplicate),
            Err(_) if preserved_unresolved.contains(&identity) => {
                unresolved_roots.push(UnresolvedAgentRoot::from_root(
                    root,
                    slterm_settings::AgentRootError::InvalidPath,
                ));
            }
            Err(_) => return Err(AgentRootsValidationError::Invalid),
        }
    }
    Ok(ValidatedAgentRoots {
        registry,
        missing_roots,
        unresolved_roots,
    })
}

/// 内置历史目录：Claude `projects` 与 Codex `sessions` 强制只读。
fn builtin_history_path(id: AgentRootId, real: &CanonicalPath, path: &CanonicalPath) -> bool {
    let Some(relative) = path.as_path().strip_prefix(real.as_path()).ok() else {
        return false;
    };
    let Some(first) = relative.components().next() else {
        return false;
    };
    let first = first.as_os_str();
    let claude = id == crate::ai_agents::AgentKind::Claude.builtin_root_id()
        && first.eq_ignore_ascii_case("projects");
    let codex = id == crate::ai_agents::AgentKind::Codex.builtin_root_id()
        && first.eq_ignore_ascii_case("sessions");
    claude || codex
}

fn history_path(registry: &AgentRootRegistry, path: &CanonicalPath) -> bool {
    registry.builtin.iter().any(|(id, _, real)| {
        path.as_path().starts_with(real.as_path()) && builtin_history_path(*id, real, path)
    })
}

/// 覆盖该路径的内置与自定义根授权；恢复、Agent 树、Hooks、Handover、
/// 保存与外部刷新共用同一构造器。内置根终端能力恒关闭。
pub(crate) fn agent_grants_for_path(
    registry: &AgentRootRegistry,
    path: &CanonicalPath,
) -> Vec<slterm_path::PathGrant> {
    let history = history_path(registry, path);
    let mut grants = Vec::new();
    for (id, _, real) in registry.builtin_roots() {
        if path.as_path().starts_with(real.as_path()) {
            let capabilities = registry.builtin_capabilities(id);
            grants.push(slterm_path::PathGrant::agent_root(
                real.clone(),
                capabilities.write && !history,
                false,
            ));
        }
    }
    for (root, real) in registry.custom_roots_with_real() {
        if path.as_path().starts_with(real.as_path()) {
            grants.push(slterm_path::PathGrant::agent_root(
                real.clone(),
                root.capabilities().allows_write() && !history,
                root.capabilities().allows_terminal(),
            ));
        }
    }
    grants
}

#[derive(Clone)]
pub(crate) struct AgentRootRegistry {
    resolver: Arc<dyn ProjectPathResolver>,
    builtin: Vec<(AgentRootId, String, CanonicalPath)>,
    /// 全部内置身份（含目录缺失者），自定义根在任何入口都无法复用。
    builtin_ids: std::collections::BTreeSet<AgentRootId>,
    builtin_writes: std::collections::BTreeMap<AgentRootId, bool>,
    roots: Vec<(AgentRoot, CanonicalPath)>,
}

impl AgentRootRegistry {
    pub(crate) fn new(resolver: Arc<dyn ProjectPathResolver>) -> Self {
        Self {
            resolver,
            builtin: Vec::new(),
            builtin_ids: std::collections::BTreeSet::new(),
            builtin_writes: std::collections::BTreeMap::new(),
            roots: Vec::new(),
        }
    }

    /// 预保留内置身份；目录缺失时依然占用身份，自定义根不得注册同 id。
    pub(crate) fn reserve_builtin_identity(&mut self, id: AgentRootId) {
        self.builtin_ids.insert(id);
    }

    /// 登记内置根的真实目录；同样参与查重，但不可删除或改路径。
    pub(crate) fn add_builtin(
        &mut self,
        id: AgentRootId,
        name: String,
        lexical: &CanonicalPath,
    ) -> Result<CanonicalPath, AgentRootRegistryError> {
        if self.builtin.iter().any(|(existing, _, _)| *existing == id)
            || self.roots.iter().any(|(root, _)| root.id() == id)
        {
            return Err(AgentRootRegistryError::DuplicateIdentity);
        }
        self.builtin_ids.insert(id);
        let real = self.resolve(lexical)?;
        if let Some((_, _, existing)) = self.builtin.iter().find(|(_, _, path)| *path == real) {
            return Ok(existing.clone());
        }
        if self.find_owner(&real).is_some() {
            return Err(AgentRootRegistryError::DuplicateBuiltin);
        }
        self.builtin.push((id, name, real.clone()));
        Ok(real)
    }

    /// 应用内置根写能力；只影响已登记的内置身份，未知身份忽略。
    pub(crate) fn set_builtin_capabilities(
        &mut self,
        writes: &std::collections::BTreeMap<AgentRootId, bool>,
    ) {
        self.builtin_writes = writes.clone();
    }

    /// 内置根能力投影：终端恒不可用；写能力来自设置段。
    pub(crate) fn builtin_capabilities(
        &self,
        id: AgentRootId,
    ) -> slterm_settings::AgentRootCapabilities {
        slterm_settings::AgentRootCapabilities {
            write: self.builtin_writes.get(&id).copied().unwrap_or(false),
            terminal: false,
        }
    }

    /// 仅切换一个内置根的写能力；未知身份不产生登记。
    pub(crate) fn set_builtin_write(&mut self, id: AgentRootId, write: bool) {
        if self.builtin.iter().any(|(root_id, _, _)| *root_id == id) {
            self.builtin_writes.insert(id, write);
        }
    }

    /// 内置根与目标目录的祖先后代重叠判定；任一方向重叠都拒绝。
    ///
    /// 自定义根之间允许嵌套（能力取并集），但与内置根的任何重叠会制造
    /// 两套能力来源，故一律拒绝。判定按组件与 ASCII 大小写折叠进行。
    fn overlaps_builtin(&self, real: &CanonicalPath) -> bool {
        self.builtin.iter().any(|(_, _, builtin)| {
            slterm_path::lexical_covers(builtin.as_path(), real.as_path())
                || slterm_path::lexical_covers(real.as_path(), builtin.as_path())
        })
    }

    /// 登记自定义根：身份重复或真实目录已被占用时拒绝，且不改变现有登记。
    pub(crate) fn register(
        &mut self,
        root: AgentRoot,
        lexical: &CanonicalPath,
    ) -> Result<CanonicalPath, AgentRootRegistryError> {
        if self.contains_identity(root.id()) {
            return Err(AgentRootRegistryError::DuplicateIdentity);
        }
        let real = self.resolve(lexical)?;
        if self.overlaps_builtin(&real) {
            return Err(AgentRootRegistryError::DuplicateBuiltin);
        }
        if let Some(existing) = self.find_owner(&real) {
            return Err(AgentRootRegistryError::DuplicateRealPath(existing));
        }
        self.roots.push((root, real.clone()));
        Ok(real)
    }

    /// 改路径 = 撤销旧根 + 登记新根；新旧真实目录冲突或新解析失败时保持原状。
    pub(crate) fn change_path(
        &mut self,
        id: AgentRootId,
        new_root: AgentRoot,
        lexical: &CanonicalPath,
    ) -> Result<AgentRootPathChange, AgentRootRegistryError> {
        let index = self
            .roots
            .iter()
            .position(|(root, _)| root.id() == id)
            .ok_or(AgentRootRegistryError::UnknownRoot)?;
        if new_root.id() == id || self.contains_identity(new_root.id()) {
            return Err(AgentRootRegistryError::DuplicateIdentity);
        }
        let real = self.resolve(lexical)?;
        // 旧根自身的真实目录可被新根沿用；其他根的占用仍拒绝。
        if let Some(existing) = self
            .roots
            .iter()
            .enumerate()
            .find(|(other, (root, root_real))| {
                *other != index && root.id() != id && *root_real == real
            })
            .map(|(_, (root, _))| root.id())
        {
            return Err(AgentRootRegistryError::DuplicateRealPath(existing));
        }
        if self.overlaps_builtin(&real) {
            return Err(AgentRootRegistryError::DuplicateBuiltin);
        }
        // 改路径重置为只读：能力必须由用户在新路径上显式重新开启。
        let new_root =
            new_root.with_capabilities(slterm_settings::AgentRootCapabilities::READ_ONLY);
        let registered = new_root.id();
        self.roots[index] = (new_root, real);
        Ok(AgentRootPathChange {
            revoked: id,
            registered,
        })
    }

    /// 删除根：内置根拒绝；成功后该身份不再可用于任何写或终端授权。
    pub(crate) fn remove(&mut self, id: AgentRootId) -> Result<AgentRoot, AgentRootRegistryError> {
        let index = self
            .roots
            .iter()
            .position(|(root, _)| root.id() == id)
            .ok_or(AgentRootRegistryError::UnknownRoot)?;
        Ok(self.roots.remove(index).0)
    }

    pub(crate) fn find(&self, id: AgentRootId) -> Option<&AgentRoot> {
        self.roots
            .iter()
            .find(|(root, _)| root.id() == id)
            .map(|(root, _)| root)
    }

    pub(crate) fn real_path(&self, id: AgentRootId) -> Option<&CanonicalPath> {
        self.roots
            .iter()
            .find(|(root, _)| root.id() == id)
            .map(|(_, real)| real)
    }

    pub(crate) fn custom_roots(&self) -> impl Iterator<Item = &AgentRoot> {
        self.roots.iter().map(|(root, _)| root)
    }

    /// 自定义根与已解析的真实目录；授权只按真实目录判定。
    pub(crate) fn custom_roots_with_real(
        &self,
    ) -> impl Iterator<Item = (&AgentRoot, &CanonicalPath)> {
        self.roots.iter().map(|(root, real)| (root, real))
    }

    /// 内置根身份对应的真实目录；缺失或无登记时为 None。
    pub(crate) fn builtin_real(&self, id: AgentRootId) -> Option<&CanonicalPath> {
        self.builtin
            .iter()
            .find(|(root_id, _, _)| *root_id == id)
            .map(|(_, _, real)| real)
    }

    /// 内置根的稳定身份、展示名与真实目录；顺序与注册顺序一致。
    pub(crate) fn builtin_roots(
        &self,
    ) -> impl Iterator<Item = (AgentRootId, &str, &CanonicalPath)> {
        self.builtin
            .iter()
            .map(|(id, name, real)| (*id, name.as_str(), real))
    }

    /// 授权事实签名：内置与自定义根的已解析真实目录及能力；用于判定授权变化。
    pub(crate) fn authorization_signature(
        &self,
    ) -> std::collections::BTreeMap<(AgentRootId, String), (String, bool, bool)> {
        let mut signature = std::collections::BTreeMap::new();
        for (id, _, real) in &self.builtin {
            let caps = self.builtin_capabilities(*id);
            signature.insert(
                (*id, real.as_path().to_string_lossy().into_owned()),
                (
                    real.as_path().to_string_lossy().into_owned(),
                    caps.write,
                    false,
                ),
            );
        }
        for (id, write) in &self.builtin_writes {
            if self.builtin.iter().any(|(root_id, _, _)| root_id == id) {
                continue;
            }
            signature.insert((*id, String::new()), (String::new(), *write, false));
        }
        for (root, real) in &self.roots {
            let caps = root.capabilities();
            signature.insert(
                (root.id(), real.as_path().to_string_lossy().into_owned()),
                (
                    real.as_path().to_string_lossy().into_owned(),
                    caps.write,
                    caps.terminal,
                ),
            );
        }
        signature
    }

    /// 覆盖该路径的全部根能力并集：读恒可（含内置根），写与终端逐项取或。
    /// 撤销任一根后并集按剩余根重算；无根覆盖返回 None。
    pub(crate) fn capability_union_at(
        &self,
        path: &CanonicalPath,
    ) -> Option<slterm_settings::AgentRootCapabilities> {
        let mut covered = false;
        let mut union = slterm_settings::AgentRootCapabilities::READ_ONLY;
        for (id, _, real) in &self.builtin {
            if !path.as_path().starts_with(real.as_path()) {
                continue;
            }
            covered = true;
            let capabilities = self.builtin_capabilities(*id);
            union.write |= capabilities.write;
        }
        for (root, real) in &self.roots {
            if !path.as_path().starts_with(real.as_path()) {
                continue;
            }
            covered = true;
            union.write |= root.capabilities().write;
            union.terminal |= root.capabilities().terminal;
        }
        if covered && history_path(self, path) {
            union.write = false;
        }
        covered.then_some(union)
    }

    fn resolve(&self, lexical: &CanonicalPath) -> Result<CanonicalPath, AgentRootRegistryError> {
        self.resolver
            .resolve(lexical)
            .map_err(|_| AgentRootRegistryError::Unresolved)
    }

    fn find_owner(&self, real: &CanonicalPath) -> Option<AgentRootId> {
        self.roots
            .iter()
            .find(|(_, root_real)| root_real == real)
            .map(|(root, _)| root.id())
    }

    fn contains_identity(&self, id: AgentRootId) -> bool {
        self.roots.iter().any(|(root, _)| root.id() == id)
            || self.builtin.iter().any(|(builtin, _, _)| *builtin == id)
            || self.builtin_ids.contains(&id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn create_junction(link: &Path, target: &Path) {
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .status()
            .unwrap();
        assert!(status.success(), "Windows 必须能创建临时目录 junction");
    }

    fn resolver() -> Arc<dyn ProjectPathResolver> {
        Arc::new(crate::platform::project_paths::SystemProjectPathResolver)
    }

    fn id(seed: u8) -> AgentRootId {
        let mut bytes = [0_u8; 16];
        bytes[0] = 0x01;
        bytes[1] = 0x8f;
        bytes[2] = 0x2f;
        bytes[3] = 0x7c;
        bytes[4] = 0x8f;
        bytes[5] = 0x5a;
        bytes[6] = 0x7c ^ seed;
        bytes[7] = 0x3d;
        bytes[8] = 0x9e;
        bytes[9] = 0x2b;
        bytes[10] = 0x4a;
        bytes[11] = 0x6f;
        bytes[12] = 0x8c;
        bytes[13] = 0x1d;
        bytes[14] = 0x0e;
        bytes[15] = 0x2b ^ seed;
        AgentRootId::from_bytes(bytes).unwrap()
    }

    fn root(seed: u8, path: &Path) -> AgentRoot {
        AgentRoot::custom(
            id(seed),
            format!("根 {seed}"),
            path.to_string_lossy().into_owned(),
        )
        .unwrap()
    }

    /// 自定义根经统一设置写通道往返；清空后读回空列表。
    #[test]
    fn agent_roots_roundtrip_through_settings_channel() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("settings.json");
        let root = root(1, temp.path()).with_capabilities(slterm_settings::AgentRootCapabilities {
            write: true,
            terminal: false,
        });
        save_agent_roots_at(&path, std::slice::from_ref(&root)).unwrap();
        assert_eq!(load_agent_roots_at(&path).unwrap(), vec![root]);
        save_agent_roots_at(&path, &[]).unwrap();
        assert!(load_agent_roots_at(&path).unwrap().is_empty());
    }

    /// 内置根写能力经设置通道往返；缺失段读回空表。
    #[test]
    fn builtin_write_capabilities_roundtrip_through_settings_channel() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("settings.json");
        let mut writes = std::collections::BTreeMap::new();
        writes.insert(id(9), true);
        save_builtin_agent_root_writes_at(&path, &writes).unwrap();
        assert_eq!(load_builtin_agent_root_writes_at(&path).unwrap(), writes);
        assert!(
            load_builtin_agent_root_writes_at(&temp.path().join("missing.json"))
                .unwrap()
                .is_empty()
        );
    }

    /// 同一份 RawSettings 同时决定自定义根与内置写能力，不再二次读盘。
    #[test]
    fn scan_from_raw_uses_the_supplied_settings_snapshot() {
        let temp = tempfile::tempdir().unwrap();
        let custom_dir = temp.path().join("custom");
        std::fs::create_dir(&custom_dir).unwrap();
        let custom = root(7, &custom_dir);
        let mut writes = std::collections::BTreeMap::new();
        writes.insert(id(9), true);
        let roots_segment = slterm_settings::agent_roots_to_segment(std::slice::from_ref(&custom));
        let writes_segment = slterm_settings::builtin_agent_root_writes_to_segment(&writes);
        let document = format!(
            r#"{{"agent_roots":{},"builtin_agent_root_capabilities":{}}}"#,
            slterm_settings::json::to_string_pretty(&roots_segment),
            slterm_settings::json::to_string_pretty(&writes_segment),
        );
        let raw = RawSettings::from_json_bytes(document.as_bytes());
        let scan = scan_agent_roots_with_dirs(Vec::new(), &raw, false);
        assert_eq!(scan.roots, vec![custom.clone()]);
        assert!(scan.missing_roots.is_empty());
        assert!(scan.unresolved.is_empty());
        assert!(scan.error.is_none());
        assert_eq!(scan.builtin_writes, writes);
        assert!(scan.registry.contains_identity(custom.id()));

        let failed = scan_agent_roots_with_dirs(Vec::new(), &raw, true);
        assert_eq!(failed.error, Some(AgentRootLoadError::Io));
        assert!(failed.roots.is_empty());
        assert_eq!(failed.builtin_writes, writes, "内置写能力仍来自同一快照");
    }

    /// 内置根写能力进入覆盖并集；默认关闭，显式开启后整根可写。
    #[test]
    fn builtin_write_capability_participates_in_the_covered_union() {
        let temp = tempfile::tempdir().unwrap();
        let builtin = temp.path().join("builtin");
        std::fs::create_dir(&builtin).unwrap();
        let lexical = CanonicalPath::new(builtin).unwrap();
        let mut registry = AgentRootRegistry::new(Arc::new(
            crate::platform::project_paths::SystemProjectPathResolver,
        ));
        let real = registry
            .add_builtin(id(9), "内置".into(), &lexical)
            .unwrap();
        let file = CanonicalPath::new(real.as_path().join("settings.json")).unwrap();
        assert!(!registry.capability_union_at(&file).unwrap().allows_write());
        registry.set_builtin_write(id(9), true);
        assert!(registry.capability_union_at(&file).unwrap().allows_write());
        let outside = CanonicalPath::new(temp.path().join("outside.txt")).unwrap();
        assert!(registry.capability_union_at(&outside).is_none());
    }

    /// 内置根与自定义根禁止祖先/后代重叠；兄弟目录仍可登记。
    #[test]
    fn custom_root_overlapping_builtin_in_either_direction_is_rejected() {
        let temp = tempfile::tempdir().unwrap();
        let builtin = temp.path().join("builtin");
        let child = builtin.join("child");
        std::fs::create_dir_all(&child).unwrap();
        let sibling = temp.path().join("sibling");
        std::fs::create_dir(&sibling).unwrap();
        let mut registry = AgentRootRegistry::new(resolver());
        let builtin_lexical = CanonicalPath::new(builtin.clone()).unwrap();
        registry
            .add_builtin(id(9), "内置".into(), &builtin_lexical)
            .unwrap();

        let ancestor = CanonicalPath::new(temp.path().to_path_buf()).unwrap();
        assert_eq!(
            registry.register(root(1, temp.path()), &ancestor),
            Err(AgentRootRegistryError::DuplicateBuiltin),
            "内置根的祖先目录不得登记为自定义根"
        );
        let descendant = CanonicalPath::new(child.clone()).unwrap();
        assert_eq!(
            registry.register(root(2, &child), &descendant),
            Err(AgentRootRegistryError::DuplicateBuiltin),
            "内置根的后代目录不得登记为自定义根"
        );
        let sibling_lexical = CanonicalPath::new(sibling.clone()).unwrap();
        assert!(
            registry
                .register(root(3, &sibling), &sibling_lexical)
                .is_ok(),
            "不重叠的兄弟目录必须可登记"
        );
    }

    /// 换路径同样按祖先/后代重叠拒绝，并保持原根登记。
    #[test]
    fn change_path_rejects_overlap_with_builtin() {
        let temp = tempfile::tempdir().unwrap();
        let builtin = temp.path().join("builtin");
        let child = builtin.join("child");
        std::fs::create_dir_all(&child).unwrap();
        let sibling = temp.path().join("sibling");
        std::fs::create_dir(&sibling).unwrap();
        let mut registry = AgentRootRegistry::new(resolver());
        let builtin_lexical = CanonicalPath::new(builtin.clone()).unwrap();
        registry
            .add_builtin(id(9), "内置".into(), &builtin_lexical)
            .unwrap();
        let sibling_lexical = CanonicalPath::new(sibling.clone()).unwrap();
        registry
            .register(root(1, &sibling), &sibling_lexical)
            .unwrap();

        let descendant = CanonicalPath::new(child.clone()).unwrap();
        assert_eq!(
            registry.change_path(id(1), root(2, &child), &descendant),
            Err(AgentRootRegistryError::DuplicateBuiltin)
        );
        assert!(registry.find(id(1)).is_some(), "换路径失败必须保留原根");
    }

    /// 自定义根之间允许嵌套：能力按覆盖并集计算。
    #[test]
    fn nested_custom_roots_union_capabilities() {
        let temp = tempfile::tempdir().unwrap();
        let outer = temp.path().join("outer");
        let inner = outer.join("inner");
        std::fs::create_dir_all(&inner).unwrap();
        let mut registry = AgentRootRegistry::new(resolver());
        let outer_root =
            root(1, &outer).with_capabilities(slterm_settings::AgentRootCapabilities {
                write: false,
                terminal: true,
            });
        let inner_root =
            root(2, &inner).with_capabilities(slterm_settings::AgentRootCapabilities {
                write: true,
                terminal: false,
            });
        registry
            .register(outer_root, &CanonicalPath::new(outer.clone()).unwrap())
            .unwrap();
        registry
            .register(inner_root, &CanonicalPath::new(inner.clone()).unwrap())
            .unwrap();

        let inner_file = CanonicalPath::new(inner.join("a.txt")).unwrap();
        let union = registry.capability_union_at(&inner_file).unwrap();
        assert!(union.allows_write(), "内层根的写能力必须并入");
        assert!(union.allows_terminal(), "外层根的终端能力必须并入");
    }

    /// 内置根之间允许嵌套：祖先根的写能力覆盖嵌套根子树。
    #[test]
    fn builtin_ancestor_capability_covers_nested_builtin_root() {
        let temp = tempfile::tempdir().unwrap();
        let outer = temp.path().join("builtin");
        let inner = outer.join("nested");
        std::fs::create_dir_all(&inner).unwrap();
        let mut registry = AgentRootRegistry::new(resolver());
        registry
            .add_builtin(
                id(9),
                "外层".into(),
                &CanonicalPath::new(outer.clone()).unwrap(),
            )
            .unwrap();
        registry
            .add_builtin(
                id(8),
                "内层".into(),
                &CanonicalPath::new(inner.clone()).unwrap(),
            )
            .unwrap();
        registry.set_builtin_write(id(9), true);
        let inner_file = CanonicalPath::new(inner.join("settings.json")).unwrap();
        assert!(
            registry
                .capability_union_at(&inner_file)
                .unwrap()
                .allows_write(),
            "祖先内置根的写能力必须覆盖嵌套内置根"
        );
    }

    /// 段结构非法时读取报错且不覆盖原文件，不把损坏当空配置。
    #[test]
    fn agent_roots_load_rejects_malformed_segment_without_overwrite() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("settings.json");
        let original = br#"{"agent_roots":{"roots":"broken"}}"#;
        std::fs::write(&path, original).unwrap();
        assert!(load_agent_roots_at(&path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), original);
    }

    /// 编辑面候选校验区分重复自定义、内置占用与非法路径。
    #[test]
    fn validation_reports_duplicate_kinds_for_edit_surface() {
        let temp = tempfile::tempdir().unwrap();
        let first = temp.path().join("first");
        let second = temp.path().join("second");
        let builtin = temp.path().join("builtin");
        for directory in [&first, &second, &builtin] {
            std::fs::create_dir(directory).unwrap();
        }
        let dirs = vec![crate::agent_dirs::AgentGlobalDir {
            cli_id: "claude".into(),
            root_id: id(9),
            display_name: "内置".into(),
            path: builtin.clone(),
            exists: true,
        }];

        assert!(validate_agent_roots(&dirs, &[root(1, &first)]).is_ok());
        assert!(matches!(
            validate_agent_roots(&dirs, &[root(1, &first), root(2, &first)]),
            Err(AgentRootsValidationError::Duplicate)
        ));
        assert!(matches!(
            validate_agent_roots(&dirs, &[root(1, &builtin)]),
            Err(AgentRootsValidationError::DuplicateBuiltin)
        ));
        assert!(matches!(
            validate_agent_roots(&dirs, &[root(1, &temp.path().join("missing"))]),
            Err(AgentRootsValidationError::Invalid)
        ));
        assert!(validate_agent_roots(&dirs, &[]).is_ok());
        let _ = second;
    }

    /// 宽容校验只放行身份与路径未改动的持久缺失根，不改动的缺失根不阻断其他编辑。
    #[test]
    fn validation_tolerates_preserved_missing_but_rejects_new_missing_roots() {
        let temp = tempfile::tempdir().unwrap();
        let present = temp.path().join("present");
        std::fs::create_dir(&present).unwrap();
        let missing_path = temp.path().join("missing");
        let missing_root = root(2, &missing_path);
        let present_root = root(1, &present);
        let identity = (missing_root.id(), missing_root.path().to_owned());
        let preserved = std::collections::BTreeSet::from([identity.clone()]);
        let empty = std::collections::BTreeSet::new();

        let candidate_roots = [present_root.clone(), missing_root.clone()];
        let validated = validate_agent_roots_tolerant(&[], &candidate_roots, &preserved, &empty)
            .expect("未改动的持久缺失根必须被宽容保留");
        assert!(validated.registry.real_path(present_root.id()).is_some());
        assert_eq!(validated.missing_roots, vec![missing_root.clone()]);

        assert!(matches!(
            validate_agent_roots_tolerant(&[], std::slice::from_ref(&missing_root), &empty, &empty),
            Err(AgentRootsValidationError::Invalid)
        ));
        let changed = missing_root
            .clone()
            .with_path(
                missing_root.id(),
                temp.path()
                    .join("other-missing")
                    .to_string_lossy()
                    .into_owned(),
            )
            .unwrap();
        assert!(matches!(
            validate_agent_roots_tolerant(&[], &[changed], &preserved, &empty),
            Err(AgentRootsValidationError::Invalid)
        ));
    }

    /// 内置根目录在校验时实时探测：扫描时不存在、随后出现的真实内置目录仍参与重叠拒绝。
    #[test]
    fn validation_probes_builtin_directories_in_real_time() {
        let temp = tempfile::tempdir().unwrap();
        let outer = temp.path().join("late-outer");
        let inner = outer.join("late-inner");
        std::fs::create_dir_all(&inner).unwrap();
        let dirs = vec![crate::agent_dirs::AgentGlobalDir {
            cli_id: "claude".into(),
            root_id: id(9),
            display_name: "内置".into(),
            path: inner.clone(),
            exists: false,
        }];
        assert!(matches!(
            validate_agent_roots(&dirs, &[root(1, &outer)]),
            Err(AgentRootsValidationError::DuplicateBuiltin)
        ));
        assert!(matches!(
            validate_agent_roots(&dirs, &[root(1, &inner)]),
            Err(AgentRootsValidationError::DuplicateBuiltin)
        ));
    }

    /// 内置根的真实目录同样参与查重：重复内置或自定义别名都必须拒绝。
    #[test]
    fn builtin_roots_participate_in_real_path_deduplication() {
        let temp = tempfile::tempdir().unwrap();
        let real = temp.path().join("agent-home");
        std::fs::create_dir(&real).unwrap();
        let alias = temp.path().join("agent-alias");
        create_junction(&alias, &real);
        let mut registry = AgentRootRegistry::new(resolver());
        registry
            .add_builtin(id(9), "内置".into(), &CanonicalPath::new(&real).unwrap())
            .unwrap();

        assert_eq!(
            registry.add_builtin(
                id(8),
                "重复内置".into(),
                &CanonicalPath::new(&alias).unwrap(),
            ),
            Ok(registry
                .builtin_roots()
                .next()
                .expect("内置根已登记")
                .2
                .clone()),
            "builtin 别名只保留一个真实根"
        );
        assert_eq!(registry.builtin_roots().count(), 1);
        assert_eq!(
            registry.register(root(1, &alias), &CanonicalPath::new(&alias).unwrap(),),
            Err(AgentRootRegistryError::DuplicateBuiltin)
        );
        let union = registry
            .capability_union_at(&CanonicalPath::new(real.join("nested")).unwrap())
            .expect("内置根必须参与能力并集");
        assert!(!union.write && !union.terminal, "内置根固定只读且禁终端");
    }

    /// 历史目录（Claude projects / Codex sessions）在根内强制只读，
    /// 删除只能走导航历史的确认与回收站删除链。
    #[test]
    fn builtin_history_directories_stay_read_only_inside_writable_roots() {
        let temp = tempfile::tempdir().unwrap();
        let claude = temp.path().join(".claude");
        let projects = claude.join("projects").join("session.jsonl");
        std::fs::create_dir_all(projects.parent().unwrap()).unwrap();
        std::fs::write(&projects, "{}").unwrap();
        let mut registry = AgentRootRegistry::new(resolver());
        let claude_real = registry
            .add_builtin(
                crate::ai_agents::AgentKind::Claude.builtin_root_id(),
                "Claude".into(),
                &CanonicalPath::new(&claude).unwrap(),
            )
            .unwrap();
        registry.set_builtin_write(crate::ai_agents::AgentKind::Claude.builtin_root_id(), true);
        let history = CanonicalPath::new(dunce::canonicalize(&projects).unwrap()).unwrap();
        assert!(
            !registry
                .capability_union_at(&history)
                .unwrap()
                .allows_write(),
            "历史目录不得继承根写能力"
        );
        let grants = agent_grants_for_path(&registry, &history);
        assert_eq!(
            grants,
            vec![slterm_path::PathGrant::agent_root(
                claude_real,
                false,
                false
            )],
            "内置祖先根可写也不得覆盖历史目录只读"
        );
    }

    /// 共享 grant 构造器：内置与自定义根能力按同一事实投影为子树授权。
    #[test]
    fn shared_agent_grant_builder_matches_registry_capabilities() {
        let temp = tempfile::tempdir().unwrap();
        let builtin = temp.path().join("builtin");
        let custom = temp.path().join("custom");
        std::fs::create_dir_all(&builtin).unwrap();
        std::fs::create_dir_all(&custom).unwrap();
        let mut registry = AgentRootRegistry::new(resolver());
        let builtin_real = registry
            .add_builtin(id(9), "内置".into(), &CanonicalPath::new(&builtin).unwrap())
            .unwrap();
        registry
            .register(root(1, &custom), &CanonicalPath::new(&custom).unwrap())
            .unwrap();
        registry.set_builtin_write(id(9), true);
        let custom_real = CanonicalPath::new(&custom).unwrap();
        let builtin_file = CanonicalPath::new(builtin.join("settings.json")).unwrap();
        assert_eq!(
            agent_grants_for_path(&registry, &builtin_file),
            vec![slterm_path::PathGrant::agent_root(
                builtin_real,
                true,
                false
            )]
        );
        let custom_file = CanonicalPath::new(custom.join("notes.txt")).unwrap();
        assert_eq!(
            agent_grants_for_path(&registry, &custom_file),
            vec![slterm_path::PathGrant::agent_root(
                custom_real,
                false,
                false
            )]
        );
        let outside = CanonicalPath::new(temp.path().join("outside.txt")).unwrap();
        assert!(agent_grants_for_path(&registry, &outside).is_empty());
    }

    /// 生产加载：自定义根与内置根真实目录冲突时保留内置根并显式报错。
    #[test]
    fn production_registry_keeps_builtin_roots_when_custom_root_duplicates() {
        let temp = tempfile::tempdir().unwrap();
        let real = temp.path().join("builtin-home");
        std::fs::create_dir(&real).unwrap();
        let alias = temp.path().join("custom-alias");
        create_junction(&alias, &real);
        let builtin = crate::agent_dirs::AgentGlobalDir {
            cli_id: "claude".to_owned(),
            root_id: id(9),
            display_name: "内置".to_owned(),
            path: real.clone(),
            exists: true,
        };

        let (registry, unresolved, missing_roots) =
            build_agent_root_registry(&[builtin], &[root(1, &alias)]);

        assert!(missing_roots.is_empty(), "冲突不是目录缺失");
        assert_eq!(unresolved.len(), 1, "冲突的自定义根保留为未解析项");
        assert_eq!(unresolved[0].id(), Some(id(1)));
        assert_eq!(registry.builtin_roots().count(), 1);
        assert!(
            registry.custom_roots().next().is_none(),
            "冲突的自定义根不得登记"
        );
    }

    /// 合法自定义根的真实目录缺失属于「未发现」，不是配置损坏。
    #[test]
    fn production_registry_classifies_missing_root_as_missing_not_unresolved() {
        let temp = tempfile::tempdir().unwrap();
        let missing = temp.path().join("not-installed");
        let (registry, unresolved, missing_roots) =
            build_agent_root_registry(&[], &[root(1, &missing)]);

        assert!(unresolved.is_empty());
        assert_eq!(missing_roots.len(), 1);
        assert_eq!(missing_roots[0].id(), id(1));
        assert_eq!(registry.custom_roots().count(), 0);
    }

    /// 新根默认可读但写与终端分别拒绝；开启写不隐含终端能力。
    #[test]
    fn agent_root_default_capabilities() {
        let temp = tempfile::tempdir().unwrap();
        let mut registry = AgentRootRegistry::new(resolver());
        registry
            .register(
                root(1, temp.path()),
                &CanonicalPath::new(temp.path()).unwrap(),
            )
            .unwrap();
        let registered = registry.find(id(1)).unwrap();
        assert!(!registered.capabilities().allows_write());
        assert!(!registered.capabilities().allows_terminal());

        let writable =
            root(1, temp.path()).with_capabilities(slterm_settings::AgentRootCapabilities {
                write: true,
                terminal: false,
            });
        let mut registry = AgentRootRegistry::new(resolver());
        registry
            .register(writable, &CanonicalPath::new(temp.path()).unwrap())
            .unwrap();
        let registered = registry.find(id(1)).unwrap();
        assert!(registered.capabilities().allows_write());
        assert!(!registered.capabilities().allows_terminal());
    }

    /// 写能力不隐含终端：写根授权的 TerminalCwd 请求仍被拒绝。
    #[test]
    fn agent_files_write_does_not_imply_terminal() {
        use slterm_path::{PathGrant, PathOperation, PathPolicy, PathRequest, ResolvedPath};

        let temp = tempfile::tempdir().unwrap();
        let dir = CanonicalPath::new(dunce::canonicalize(temp.path()).unwrap()).unwrap();
        let request = PathRequest {
            operation: PathOperation::TerminalCwd,
            lexical_path: dir.as_path().to_path_buf(),
            root_hints: Vec::new(),
            session_grant: None,
            expected_authorization_generation: crate::app_shell::authorization::current_generation(
            ),
        };
        let resolved = ResolvedPath::new(dir.clone(), None);
        assert!(
            PathPolicy::authorize(
                &request,
                &resolved,
                &[PathGrant::agent_root(dir.clone(), true, false)],
                crate::app_shell::authorization::current_generation(),
            )
            .is_err(),
            "写能力不得隐含终端 cwd 授权"
        );
        assert!(
            PathPolicy::authorize(
                &request,
                &resolved,
                &[PathGrant::agent_root(dir.clone(), false, true)],
                crate::app_shell::authorization::current_generation(),
            )
            .is_ok(),
            "显式终端能力根必须可作为 cwd"
        );
    }

    /// 多根覆盖同一文件时能力并集取或；撤销可写根后按剩余根重算。
    #[test]
    fn agent_root_capability_union_service_semantics() {
        let temp = tempfile::tempdir().unwrap();
        let outer = temp.path().join("outer");
        let inner = outer.join("inner");
        std::fs::create_dir_all(&inner).unwrap();
        let file = CanonicalPath::new(inner.join("file.txt")).unwrap();
        let mut registry = AgentRootRegistry::new(resolver());
        // 先登记可写内层、后登记只读外层：并集退化为覆盖赋值时首断言即失败。
        let writable = root(2, &inner).with_capabilities(slterm_settings::AgentRootCapabilities {
            write: true,
            terminal: false,
        });
        registry
            .register(writable, &CanonicalPath::new(&inner).unwrap())
            .unwrap();
        registry
            .register(root(1, &outer), &CanonicalPath::new(&outer).unwrap())
            .unwrap();

        let union = registry.capability_union_at(&file).unwrap();
        assert!(union.write, "外层只读与内层可写必须取并集");
        assert!(!union.terminal);

        registry.remove(id(2)).unwrap();
        let union = registry.capability_union_at(&file).unwrap();
        assert!(!union.write, "撤销可写根后并集必须按剩余根重算");

        let outside = CanonicalPath::new(temp.path().join("elsewhere")).unwrap();
        assert!(registry.capability_union_at(&outside).is_none());
    }

    /// Agent 根之间跨根复制逐项产生目标；跨根剪切逐项拒绝且不产生目标。
    #[test]
    fn agent_files_cross_root_copy_and_cut() {
        use slterm_sidebar::{
            FileClipboard, FileClipboardItem, FileClipboardMode, FileTreeEntryKind, FileTreeRoot,
            PasteRejectionReason, PasteTarget,
        };

        let temp = tempfile::tempdir().unwrap();
        let source_dir = temp.path().join("clip-a");
        let target_dir = temp.path().join("clip-b");
        std::fs::create_dir_all(&source_dir).unwrap();
        std::fs::create_dir_all(&target_dir).unwrap();
        std::fs::write(source_dir.join("one.txt"), "one\n").unwrap();
        let source =
            CanonicalPath::new(dunce::canonicalize(source_dir.join("one.txt")).unwrap()).unwrap();
        let target = CanonicalPath::new(dunce::canonicalize(&target_dir).unwrap()).unwrap();
        let source_root = FileTreeRoot::Agent(id(1));
        let target_root = FileTreeRoot::Agent(id(2));
        let item = FileClipboardItem {
            root: source_root,
            path: source,
            kind: FileTreeEntryKind::File,
        };

        let copied = FileClipboard::new(FileClipboardMode::Copy, vec![item.clone()]).plan_paste(
            PasteTarget {
                root: target_root.clone(),
                directory: target.clone(),
            },
        );
        assert_eq!(copied.items.len(), 1, "跨根复制必须逐项产生目标");
        assert_eq!(
            copied.items[0].target,
            CanonicalPath::new(target_dir.join("one.txt")).unwrap()
        );
        assert!(copied.rejections.is_empty());

        let cut = FileClipboard::new(FileClipboardMode::Cut, vec![item]).plan_paste(PasteTarget {
            root: target_root,
            directory: target,
        });
        assert!(cut.items.is_empty(), "跨根剪切不得产生目标");
        assert_eq!(cut.rejections[0].reason, PasteRejectionReason::CrossRootCut);
    }

    /// 链接别名指向同一真实目录时不形成重复根。
    #[test]
    fn agent_root_real_directory_dedup() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("target");
        std::fs::create_dir(&target).unwrap();
        let link = temp.path().join("alias");
        create_junction(&link, &target);

        let mut registry = AgentRootRegistry::new(resolver());
        registry
            .register(root(1, &target), &CanonicalPath::new(&target).unwrap())
            .unwrap();
        let duplicate = registry
            .register(root(2, &link), &CanonicalPath::new(&link).unwrap())
            .unwrap_err();
        assert_eq!(duplicate, AgentRootRegistryError::DuplicateRealPath(id(1)));
        assert!(registry.find(id(2)).is_none());

        let other = temp.path().join("other");
        std::fs::create_dir(&other).unwrap();
        registry
            .register(root(2, &other), &CanonicalPath::new(&other).unwrap())
            .unwrap();
        assert!(registry.find(id(2)).is_some());
    }

    /// 重复身份与删除根：删除后授权查询消失，内置根不可删除。
    #[test]
    fn agent_root_duplicate_and_revocation() {
        let temp = tempfile::tempdir().unwrap();
        let first = temp.path().join("first");
        let second = temp.path().join("second");
        std::fs::create_dir(&first).unwrap();
        std::fs::create_dir(&second).unwrap();

        let mut registry = AgentRootRegistry::new(resolver());
        registry
            .register(root(1, &first), &CanonicalPath::new(&first).unwrap())
            .unwrap();
        assert_eq!(
            registry
                .register(root(1, &second), &CanonicalPath::new(&second).unwrap())
                .unwrap_err(),
            AgentRootRegistryError::DuplicateIdentity
        );

        let removed = registry.remove(id(1)).unwrap();
        assert_eq!(removed.id(), id(1));
        assert!(registry.find(id(1)).is_none());
        assert!(registry.real_path(id(1)).is_none());
        assert_eq!(
            registry.remove(id(1)).unwrap_err(),
            AgentRootRegistryError::UnknownRoot
        );
    }

    /// 改路径换身份：旧 id 撤销、新 id 继承能力，旧 id 不再可授权。
    #[test]
    fn agent_root_path_change_service_semantics() {
        let temp = tempfile::tempdir().unwrap();
        let first = temp.path().join("first");
        let second = temp.path().join("second");
        std::fs::create_dir(&first).unwrap();
        std::fs::create_dir(&second).unwrap();

        let mut registry = AgentRootRegistry::new(resolver());
        let original = root(1, &first).with_capabilities(slterm_settings::AgentRootCapabilities {
            write: true,
            terminal: false,
        });
        registry
            .register(original, &CanonicalPath::new(&first).unwrap())
            .unwrap();

        let moved = AgentRoot::custom(
            id(3),
            "根 1".to_owned(),
            second.to_string_lossy().into_owned(),
        )
        .unwrap();
        let change = registry
            .change_path(id(1), moved, &CanonicalPath::new(&second).unwrap())
            .unwrap();
        assert_eq!(change.revoked, id(1));
        assert_eq!(change.registered, id(3));
        assert!(registry.find(id(1)).is_none(), "旧身份必须撤销");
        let registered = registry.find(id(3)).unwrap();
        assert!(
            !registered.capabilities().allows_write(),
            "改路径不得沿用旧根写能力"
        );
        assert_eq!(
            registry.real_path(id(3)).unwrap().as_path(),
            dunce::canonicalize(&second).unwrap()
        );

        // 调用方传入带写/终端能力的新根时，服务自身仍必须重置为只读。
        let third = temp.path().join("third");
        std::fs::create_dir(&third).unwrap();
        let writable = AgentRoot::custom(
            id(4),
            "根 4".to_owned(),
            third.to_string_lossy().into_owned(),
        )
        .unwrap()
        .with_capabilities(slterm_settings::AgentRootCapabilities {
            write: true,
            terminal: true,
        });
        registry
            .change_path(id(3), writable, &CanonicalPath::new(&third).unwrap())
            .unwrap();
        let reset = registry.find(id(4)).unwrap();
        assert!(!reset.capabilities().allows_write());
        assert!(!reset.capabilities().allows_terminal());
        assert_eq!(
            reset.capabilities(),
            slterm_settings::AgentRootCapabilities::READ_ONLY
        );
    }

    /// 自定义根不得复用内置根身份：内置目录存在与缺失时都必须拒绝。
    #[test]
    fn custom_roots_cannot_reuse_builtin_identities() {
        let temp = tempfile::tempdir().unwrap();
        let builtin_dir = temp.path().join("builtin");
        let custom_dir = temp.path().join("custom");
        let missing_builtin_dir = temp.path().join("missing-builtin");
        std::fs::create_dir(&builtin_dir).unwrap();
        std::fs::create_dir(&custom_dir).unwrap();
        let present = crate::agent_dirs::AgentGlobalDir {
            cli_id: "claude".to_owned(),
            root_id: id(9),
            display_name: "内置".to_owned(),
            path: builtin_dir,
            exists: true,
        };
        let missing = crate::agent_dirs::AgentGlobalDir {
            cli_id: "codex".to_owned(),
            root_id: id(8),
            display_name: "缺失内置".to_owned(),
            path: missing_builtin_dir,
            exists: false,
        };

        let duplicate_present = AgentRoot::custom(
            id(9),
            "冲突".to_owned(),
            custom_dir.to_string_lossy().into_owned(),
        )
        .unwrap();
        let (registry, unresolved, _) =
            build_agent_root_registry(std::slice::from_ref(&present), &[duplicate_present]);
        assert_eq!(registry.builtin_roots().count(), 1);
        assert!(registry.custom_roots().next().is_none());
        assert_eq!(unresolved.len(), 1);
        assert_eq!(unresolved[0].id(), Some(id(9)));

        let duplicate_missing = AgentRoot::custom(
            id(8),
            "复用缺失内置".to_owned(),
            custom_dir.to_string_lossy().into_owned(),
        )
        .unwrap();
        let (registry, unresolved, missing_roots) =
            build_agent_root_registry(&[present.clone(), missing], &[duplicate_missing]);
        assert_eq!(registry.builtin_roots().count(), 1);
        assert!(registry.custom_roots().next().is_none());
        assert_eq!(unresolved.len(), 1);
        assert_eq!(unresolved[0].id(), Some(id(8)));
        assert!(missing_roots.is_empty());

        let candidate = AgentRoot::custom(
            id(8),
            "候选".to_owned(),
            custom_dir.to_string_lossy().into_owned(),
        )
        .unwrap();
        assert!(
            validate_agent_roots(
                &[
                    present,
                    crate::agent_dirs::AgentGlobalDir {
                        cli_id: "codex".to_owned(),
                        root_id: id(8),
                        display_name: "缺失内置".to_owned(),
                        path: temp.path().join("missing-builtin"),
                        exists: false,
                    },
                ],
                &[candidate],
            )
            .is_err(),
            "编辑面校验也必须拒绝复用内置身份"
        );
    }
}
