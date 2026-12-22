//! Document 外部刷新、失权与真实文件重定位。

use std::io;
use std::sync::Arc;

use ropey::Rope;
use slterm_document::{
    DocumentBody, DocumentConflict, DocumentExternalChange, DocumentExternalRequest,
};
#[cfg(test)]
use slterm_document::{DocumentId, DocumentRegistry, ExternalChangeError};
use slterm_path::{CanonicalPath, PathGrant, PathOperation, PathPolicy, PathRequest, ResolvedPath};
use uuid::Uuid;

use super::file_editor::document::Document;
use crate::platform::document_paths::{DocumentPathResolver, SystemDocumentPathResolver};

pub(crate) struct DocumentExternalResult {
    pub(crate) change: DocumentExternalChange,
    pub(crate) paged: Option<Arc<super::paged_document::PagedDocument>>,
}

impl From<DocumentExternalChange> for DocumentExternalResult {
    fn from(change: DocumentExternalChange) -> Self {
        Self {
            change,
            paged: None,
        }
    }
}

pub(crate) struct DocumentExternalService {
    resolver: Arc<dyn DocumentPathResolver>,
}

impl Default for DocumentExternalService {
    fn default() -> Self {
        Self {
            resolver: Arc::new(SystemDocumentPathResolver),
        }
    }
}

impl DocumentExternalService {
    #[cfg(test)]
    fn request(
        registry: &DocumentRegistry,
        id: DocumentId,
        authorization_generation: u64,
    ) -> io::Result<Option<DocumentExternalRequest>> {
        match registry.external_request(id, authorization_generation) {
            Ok(request) => Ok(Some(request)),
            Err(ExternalChangeError::ReadRevoked) => Ok(None),
            Err(error) => Err(io::Error::other(error)),
        }
    }

    pub(crate) fn authorize(
        request: &DocumentExternalRequest,
        lexical: &CanonicalPath,
        resolved: &ResolvedPath,
        grants: &[PathGrant],
        current_generation: u64,
    ) -> bool {
        let path_request = PathRequest {
            operation: PathOperation::Read,
            lexical_path: lexical.as_path().to_path_buf(),
            root_hints: Vec::new(),
            session_grant: None,
            expected_authorization_generation: request.authorization_generation(),
        };
        PathPolicy::authorize(&path_request, resolved, grants, current_generation).is_ok()
    }

    fn read(
        &self,
        request: DocumentExternalRequest,
        lexical: &CanonicalPath,
        grants: &[PathGrant],
        current_generation: u64,
    ) -> io::Result<DocumentExternalResult> {
        let resolved = match self.resolver.resolve(lexical) {
            Ok(resolved) => resolved,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(DocumentExternalResult::from(
                    DocumentExternalChange::Deleted(request),
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                let location = attempted_location(&request);
                return Ok(DocumentExternalResult::from(
                    DocumentExternalChange::ReadRevoked { request, location },
                ));
            }
            Err(error) => return Err(error),
        };
        if !Self::authorize(&request, lexical, &resolved, grants, current_generation) {
            return Ok(DocumentExternalResult::from(
                DocumentExternalChange::ReadRevoked {
                    request,
                    location: resolved,
                },
            ));
        }
        let requested_encoding = request.metadata().encoding.encoding;
        let document = match Document::load_with_encoding(
            resolved.canonical_path().as_path(),
            Some(requested_encoding),
        ) {
            Ok(document) => document,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(DocumentExternalResult::from(
                    DocumentExternalChange::Deleted(request),
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                return Ok(DocumentExternalResult::from(
                    DocumentExternalChange::ReadRevoked {
                        request,
                        location: resolved,
                    },
                ));
            }
            Err(error) => return Err(error),
        };
        if document.location() != &resolved {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "外部刷新期间文件身份已变化",
            ));
        }
        if document.total_bytes > slterm_document::EDITABLE_LIMIT_BYTES {
            let paged = match super::paged_document::PagedDocument::open(
                &resolved,
                Some(requested_encoding),
            ) {
                Ok(paged) => Arc::new(paged),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    return Ok(DocumentExternalResult::from(
                        DocumentExternalChange::Deleted(request),
                    ));
                }
                Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                    return Ok(DocumentExternalResult::from(
                        DocumentExternalChange::ReadRevoked {
                            request,
                            location: resolved,
                        },
                    ));
                }
                Err(error) => return Err(error),
            };
            let change = DocumentExternalChange::Reload {
                request,
                content: slterm_document::DocumentBody::Paged(paged.source()),
                disk_baseline: Arc::default(),
                metadata: slterm_document::DocumentMetadata {
                    encoding: paged.encoding().clone(),
                    read_only: true,
                },
                location: resolved,
                new_state: slterm_document::TextStateId::from_uuid(Uuid::now_v7())
                    .expect("系统生成的 TextStateId 必须为 v7"),
            };
            return Ok(DocumentExternalResult {
                change,
                paged: Some(paged),
            });
        }
        Ok(DocumentExternalResult::from(
            DocumentExternalChange::Reload {
                request,
                content: slterm_document::DocumentBody::Editable(Rope::from_str(&document.text)),
                disk_baseline: document.bytes.clone(),
                metadata: slterm_document::DocumentMetadata {
                    encoding: document.encoding.clone(),
                    read_only: document.read_only,
                },
                location: resolved.clone(),
                new_state: slterm_document::TextStateId::from_uuid(Uuid::now_v7())
                    .expect("系统生成的 TextStateId 必须为 v7"),
            },
        ))
    }

    /// 后台消费不可变请求；None 表示真实位置、元数据与磁盘正文均未变化。
    pub(crate) fn refresh_request(
        &self,
        request: DocumentExternalRequest,
        grants: &[PathGrant],
        current_authorization_generation: u64,
    ) -> io::Result<Option<DocumentExternalResult>> {
        let lexical = request
            .location()
            .lexical_path()
            .unwrap_or_else(|| request.location().canonical_path())
            .clone();
        let result = self.read(request, &lexical, grants, current_authorization_generation)?;
        let unchanged = match &result.change {
            DocumentExternalChange::Reload {
                request,
                content,
                disk_baseline,
                metadata,
                location,
                ..
            } => {
                disk_baseline == request.disk_baseline()
                    && location == request.location()
                    && metadata == request.metadata()
                    && content_matches_request(request, content)
            }
            _ => false,
        };
        if unchanged {
            Ok(None)
        } else {
            Ok(Some(result))
        }
    }

    #[cfg(test)]
    fn refresh(
        &self,
        registry: &DocumentRegistry,
        id: DocumentId,
        grants: &[PathGrant],
        current_authorization_generation: u64,
    ) -> io::Result<Option<DocumentExternalChange>> {
        let request = match Self::request(registry, id, current_authorization_generation)? {
            Some(request) => request,
            None => return Ok(None),
        };
        Ok(self
            .refresh_request(request, grants, current_authorization_generation)?
            .map(|result| result.change))
    }

    /// 外部改名沿用原词法父链；只有新目标仍经同一链接入口可达时才保留该入口。
    fn relocate_lexical(
        &self,
        request: &DocumentExternalRequest,
        target: &CanonicalPath,
    ) -> CanonicalPath {
        let Some(lexical) = request.location().lexical_path() else {
            return target.clone();
        };
        let canonical = request.location().canonical_path();
        if lexical == canonical {
            return target.clone();
        }
        let (Some(lexical_parent), Some(canonical_parent)) =
            (lexical.as_path().parent(), canonical.as_path().parent())
        else {
            return target.clone();
        };
        let Ok(relative) = target.as_path().strip_prefix(canonical_parent) else {
            return target.clone();
        };
        let Ok(candidate) = CanonicalPath::new(lexical_parent.join(relative)) else {
            return target.clone();
        };
        if &candidate == target {
            return candidate;
        }
        match self.resolver.resolve(&candidate) {
            Ok(resolved) if resolved.canonical_path() == target => candidate,
            _ => target.clone(),
        }
    }

    /// 外部改名按请求捕获的身份与磁盘基线重绑；正文比较不读取前台 Registry。
    pub(crate) fn relocate(
        &self,
        request: DocumentExternalRequest,
        target: &CanonicalPath,
        grants: &[PathGrant],
        current_authorization_generation: u64,
    ) -> io::Result<DocumentExternalResult> {
        let lexical = self.relocate_lexical(&request, target);
        let DocumentExternalResult { change, paged } =
            self.read(request, &lexical, grants, current_authorization_generation)?;
        let change = match change {
            DocumentExternalChange::Reload {
                request,
                content,
                disk_baseline,
                metadata,
                location,
                ..
            } if location.file_identity() == request.location().file_identity()
                && disk_baseline.as_ref() == request.disk_baseline().as_ref()
                && &metadata == request.metadata()
                && content_matches_request(&request, &content) =>
            {
                DocumentExternalChange::Relocated { request, location }
            }
            DocumentExternalChange::Reload {
                request,
                content,
                disk_baseline,
                location,
                ..
            } if location.file_identity() != request.location().file_identity() => {
                let conflict = match content {
                    DocumentBody::Editable(_) => {
                        DocumentConflict::modified(location, disk_baseline)
                    }
                    DocumentBody::Paged(_) => DocumentConflict::modified_paged(location),
                };
                DocumentExternalChange::Conflict { request, conflict }
            }
            change => change,
        };
        Ok(DocumentExternalResult { change, paged })
    }
}

fn attempted_location(request: &DocumentExternalRequest) -> ResolvedPath {
    let mut location = ResolvedPath::new(
        request.location().canonical_path().clone(),
        request.location().file_identity(),
    );
    if let Some(lexical) = request.location().lexical_path() {
        location = location.with_lexical(lexical.clone());
    }
    if let Some(origin) = request.location().link_origin() {
        location = location.with_link_origin(origin.clone());
    }
    location
}

fn content_matches_request(request: &DocumentExternalRequest, content: &DocumentBody) -> bool {
    match (request.body(), content) {
        (DocumentBody::Paged(current), DocumentBody::Paged(next)) => {
            super::paged_document::paged_source_matches(current, next)
        }
        (DocumentBody::Editable(_), DocumentBody::Editable(_)) => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use slterm_document::{
        DocumentExternalChange, DocumentRegistry, EditOrigin, EditTransaction,
        ExternalApplyOutcome, MergePolicy, TextEdit, TextStateId,
    };
    use slterm_path::{CanonicalPath, PathGrant};
    use uuid::Uuid;

    use super::DocumentExternalService;
    use crate::app_shell::documents::DocumentOpenService;

    fn replace_local(registry: &mut DocumentRegistry, id: slterm_document::DocumentId, text: &str) {
        let session = registry.session(id).unwrap();
        let revision = session.text_revision();
        let end = session.text().unwrap().len();
        registry
            .apply(
                EditTransaction {
                    expected_text: None,
                    document_id: id,
                    expected_text_revision: revision,
                    edits: vec![TextEdit::new(0..end, text)],
                    origin: EditOrigin::ReplaceAll,
                    merge_policy: MergePolicy::Disallowed,
                },
                TextStateId::from_uuid(Uuid::now_v7()).unwrap(),
                Instant::now(),
            )
            .unwrap();
    }

    #[test]
    fn clean_external_change_reloads_and_dirty_change_conflicts() {
        let temp = tempfile::tempdir().unwrap();
        let root = CanonicalPath::new(dunce::canonicalize(temp.path()).unwrap()).unwrap();
        let file = temp.path().join("file.txt");
        std::fs::write(&file, "old").unwrap();
        let mut registry = DocumentRegistry::new();
        let opened = DocumentOpenService::default()
            .open(&mut registry, &root, &CanonicalPath::new(&file).unwrap())
            .unwrap();
        std::fs::write(&file, "outside").unwrap();
        let change = DocumentExternalService::default()
            .refresh(
                &registry,
                opened.id,
                &[PathGrant::project_root(root.clone())],
                0,
            )
            .unwrap()
            .unwrap();
        registry.apply_external(change, Instant::now()).unwrap();
        assert_eq!(
            registry
                .session(opened.id)
                .unwrap()
                .text()
                .unwrap()
                .to_string(),
            "outside"
        );
        assert!(!registry.session(opened.id).unwrap().is_dirty());

        replace_local(&mut registry, opened.id, "local");
        std::fs::write(&file, "other").unwrap();
        let change = DocumentExternalService::default()
            .refresh(&registry, opened.id, &[PathGrant::project_root(root)], 0)
            .unwrap()
            .unwrap();
        let outcome = registry.apply_external(change, Instant::now()).unwrap();
        assert_eq!(outcome, ExternalApplyOutcome::Conflict);
        assert_eq!(
            registry
                .session(opened.id)
                .unwrap()
                .text()
                .unwrap()
                .to_string(),
            "local"
        );
        assert_eq!(
            registry
                .session(opened.id)
                .unwrap()
                .external_conflict()
                .unwrap()
                .disk_baseline()
                .unwrap()
                .as_ref(),
            b"other"
        );
    }

    #[test]
    fn external_permission_change_updates_read_only_without_rebuilding_text() {
        let temp = tempfile::tempdir().unwrap();
        let root = CanonicalPath::new(dunce::canonicalize(temp.path()).unwrap()).unwrap();
        let file = temp.path().join("file.txt");
        std::fs::write(&file, "same").unwrap();
        let mut registry = DocumentRegistry::new();
        let opened = DocumentOpenService::default()
            .open(&mut registry, &root, &CanonicalPath::new(&file).unwrap())
            .unwrap();
        let mut permissions = std::fs::metadata(&file).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&file, permissions).unwrap();

        let change = DocumentExternalService::default()
            .refresh(&registry, opened.id, &[PathGrant::project_root(root)], 0)
            .unwrap()
            .unwrap();
        registry.apply_external(change, Instant::now()).unwrap();

        let session = registry.session(opened.id).unwrap();
        assert!(session.is_read_only());
        assert_eq!(session.text().unwrap().to_string(), "same");
        assert_eq!(session.text_revision(), 0);
        #[allow(clippy::permissions_set_readonly_false)]
        {
            let mut permissions = std::fs::metadata(&file).unwrap().permissions();
            permissions.set_readonly(false);
            std::fs::set_permissions(&file, permissions).unwrap();
        }
    }

    fn create_junction(link: &std::path::Path, target: &std::path::Path) {
        let status = std::process::Command::new("cmd.exe")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .status()
            .unwrap();
        assert!(status.success(), "Windows 必须能创建临时目录 junction");
    }

    #[test]
    fn link_refresh_and_rename_preserve_lexical_origin_and_authorization() {
        let temp = tempfile::tempdir().unwrap();
        let project_path = temp.path().join("project");
        let outside_path = temp.path().join("outside");
        std::fs::create_dir(&project_path).unwrap();
        std::fs::create_dir(&outside_path).unwrap();
        let outside_file = outside_path.join("note.txt");
        std::fs::write(&outside_file, "old").unwrap();
        let linked = project_path.join("linked");
        create_junction(&linked, &outside_path);

        let root = CanonicalPath::new(dunce::canonicalize(&project_path).unwrap()).unwrap();
        let lexical = CanonicalPath::new(project_path.join("linked/note.txt")).unwrap();
        let mut registry = DocumentRegistry::new();
        let opened = DocumentOpenService::default()
            .open(&mut registry, &root, &lexical)
            .unwrap();
        let grants = [PathGrant::project_root(root.clone())];
        {
            let location = registry.session(opened.id).unwrap().location();
            assert_eq!(
                location.canonical_path().as_path(),
                dunce::canonicalize(&outside_file).unwrap()
            );
            assert_eq!(location.lexical_path(), Some(&lexical));
            assert!(location.link_origin().is_some());
        }

        std::fs::write(&outside_file, "new").unwrap();
        let change = DocumentExternalService::default()
            .refresh(&registry, opened.id, &grants, 0)
            .unwrap()
            .unwrap();
        assert!(matches!(change, DocumentExternalChange::Reload { .. }));
        registry.apply_external(change, Instant::now()).unwrap();
        let session = registry.session(opened.id).unwrap();
        assert!(!session.is_read_revoked());
        assert_eq!(session.text().unwrap().to_string(), "new");
        assert_eq!(session.location().lexical_path(), Some(&lexical));
        assert!(session.location().link_origin().is_some());
        assert!(
            DocumentExternalService::default()
                .refresh(&registry, opened.id, &grants, 0)
                .unwrap()
                .is_none()
        );

        let target_path = outside_path.join("renamed.txt");
        std::fs::rename(&outside_file, &target_path).unwrap();
        let request = registry.external_request(opened.id, 0).unwrap();
        let change = DocumentExternalService::default()
            .relocate(
                request,
                &CanonicalPath::new(&target_path).unwrap(),
                &grants,
                0,
            )
            .unwrap()
            .change;
        assert!(matches!(change, DocumentExternalChange::Relocated { .. }));
        registry.apply_external(change, Instant::now()).unwrap();
        let expected_lexical = CanonicalPath::new(project_path.join("linked/renamed.txt")).unwrap();
        let session = registry.session(opened.id).unwrap();
        assert_eq!(session.location().lexical_path(), Some(&expected_lexical));
        assert!(session.location().link_origin().is_some());
        assert_eq!(
            session.location().canonical_path().as_path(),
            dunce::canonicalize(&target_path).unwrap()
        );

        // 链接仍在但授权撤销：失效为 ReadRevoked；链接条目被改名后按 Deleted 处理。
        let request = registry.external_request(opened.id, 0).unwrap();
        let change = DocumentExternalService::default()
            .refresh_request(request, &[], 0)
            .unwrap()
            .unwrap()
            .change;
        assert!(matches!(change, DocumentExternalChange::ReadRevoked { .. }));
        let moved_link = project_path.join("moved-linked");
        std::fs::rename(&linked, &moved_link).unwrap();
        let change = DocumentExternalService::default()
            .refresh(&registry, opened.id, &grants, 0)
            .unwrap()
            .unwrap();
        assert!(matches!(change, DocumentExternalChange::Deleted(_)));
    }
}
