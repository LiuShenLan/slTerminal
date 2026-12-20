//! AgentRoot 配置段：稳定身份、显示名、词法绝对路径与独立能力。
//!
//! 内置根来自 AgentCatalog 的默认目录，不进入本段；本段只保存自定义根。
//! 默认只读且禁止终端；写与终端能力必须显式开启。

use std::collections::BTreeMap;

use crate::identity::AgentRootId;
use crate::json::Value;

/// 单根能力：读取是根的存在意义，写与终端各自独立授权。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AgentRootCapabilities {
    pub write: bool,
    pub terminal: bool,
}

impl AgentRootCapabilities {
    /// 新根默认：可读、不可写、不可作为终端 cwd。
    pub const READ_ONLY: Self = Self {
        write: false,
        terminal: false,
    };

    pub const fn allows_write(self) -> bool {
        self.write
    }

    pub const fn allows_terminal(self) -> bool {
        self.terminal
    }
}

/// 自定义 AgentRoot 的持久事实。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentRoot {
    id: AgentRootId,
    display_name: String,
    path: String,
    capabilities: AgentRootCapabilities,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentRootError {
    EmptyName,
    NameTooLong,
    InvalidPath,
    InvalidEncoding,
    MissingField,
    DuplicateIdentity,
    DuplicatePath,
}

/// 显示名上限；名称只是展示事实，不参与授权。
const MAX_NAME_CHARS: usize = 64;

impl AgentRoot {
    /// 注册自定义根：名称与词法路径立即校验，能力固定默认只读。
    pub fn custom(
        id: AgentRootId,
        display_name: String,
        path: String,
    ) -> Result<Self, AgentRootError> {
        validate_name(&display_name)?;
        validate_path(&path)?;
        Ok(Self {
            id,
            display_name,
            path,
            capabilities: AgentRootCapabilities::READ_ONLY,
        })
    }

    pub fn with_capabilities(mut self, capabilities: AgentRootCapabilities) -> Self {
        self.capabilities = capabilities;
        self
    }

    /// 改路径：身份由「根 id + 词法路径」共同定义，调用方可复用原 id；
    /// 新路径视为新根并回到默认只读，旧路径上的写与终端授权不得随路径迁移。
    pub fn with_path(&self, id: AgentRootId, path: String) -> Result<Self, AgentRootError> {
        validate_path(&path)?;
        Ok(Self {
            id,
            display_name: self.display_name.clone(),
            path,
            capabilities: AgentRootCapabilities::READ_ONLY,
        })
    }

    pub fn id(&self) -> AgentRootId {
        self.id
    }

    pub fn display_name(&self) -> &str {
        &self.display_name
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn capabilities(&self) -> AgentRootCapabilities {
        self.capabilities
    }

    /// 持久形态：能力位独立字段，未知字段由段级合并原位保留。
    pub fn to_value(&self) -> Value {
        Value::Object(vec![
            ("id".to_owned(), Value::String(self.id.to_string())),
            ("name".to_owned(), Value::String(self.display_name.clone())),
            ("path".to_owned(), Value::String(self.path.clone())),
            ("write".to_owned(), Value::Bool(self.capabilities.write)),
            (
                "terminal".to_owned(),
                Value::Bool(self.capabilities.terminal),
            ),
        ])
    }

    /// 严格解码：缺字段或非法值拒绝，不生成部分根。
    pub fn from_value(value: &Value) -> Result<Self, AgentRootError> {
        let id = value
            .get("id")
            .and_then(Value::as_str)
            .ok_or(AgentRootError::MissingField)?
            .parse::<AgentRootId>()
            .map_err(|_| AgentRootError::InvalidEncoding)?;
        let display_name = value
            .get("name")
            .and_then(Value::as_str)
            .ok_or(AgentRootError::MissingField)?
            .to_owned();
        let path = value
            .get("path")
            .and_then(Value::as_str)
            .ok_or(AgentRootError::MissingField)?
            .to_owned();
        let capabilities = AgentRootCapabilities {
            write: value
                .get("write")
                .and_then(Value::as_bool)
                .ok_or(AgentRootError::MissingField)?,
            terminal: value
                .get("terminal")
                .and_then(Value::as_bool)
                .ok_or(AgentRootError::MissingField)?,
        };
        Ok(Self::custom(id, display_name, path)?.with_capabilities(capabilities))
    }
}

/// 自定义根段名（settings.json 顶层段）。
pub const AGENT_ROOTS_SEGMENT: &str = "agent_roots";

/// 内置根写能力段名；与自定义根分开存放，避免自定义根保存覆盖内置授权。
pub const BUILTIN_AGENT_ROOT_CAPABILITIES_SEGMENT: &str = "builtin_agent_root_capabilities";

/// 宽容解码内置根写能力：缺失或结构非法视为全关；单条非法跳过并保留其余。
pub fn builtin_agent_root_writes_from_segment(
    value: Option<&Value>,
) -> BTreeMap<AgentRootId, bool> {
    let mut writes = BTreeMap::new();
    let Some(Value::Object(members)) = value else {
        return writes;
    };
    let Some(Value::Array(items)) = members
        .iter()
        .find(|(name, _)| name == "builtin")
        .map(|(_, value)| value)
    else {
        return writes;
    };
    for item in items {
        let Value::Object(fields) = item else {
            continue;
        };
        let id = fields
            .iter()
            .find(|(name, _)| name == "id")
            .and_then(|(_, value)| value.as_str())
            .and_then(|text| text.parse::<AgentRootId>().ok());
        let write = fields
            .iter()
            .find(|(name, _)| name == "write")
            .and_then(|(_, value)| value.as_bool());
        if let (Some(id), Some(write)) = (id, write) {
            writes.insert(id, write);
        }
    }
    writes
}

/// 编码内置根写能力；空表也写出稳定结构。
pub fn builtin_agent_root_writes_to_segment(writes: &BTreeMap<AgentRootId, bool>) -> Value {
    Value::Object(vec![(
        "builtin".to_owned(),
        Value::Array(
            writes
                .iter()
                .map(|(id, write)| {
                    Value::Object(vec![
                        ("id".to_owned(), Value::String(id.to_string())),
                        ("write".to_owned(), Value::Bool(*write)),
                    ])
                })
                .collect(),
        ),
    )])
}

/// 段解码：缺失段或缺失 `roots` 视为空；结构非法整段拒绝，不返回部分根。
pub fn agent_roots_from_segment(value: Option<&Value>) -> Result<Vec<AgentRoot>, AgentRootError> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    if !matches!(value, Value::Object(_)) {
        return Err(AgentRootError::MissingField);
    }
    let Some(roots) = value.get("roots") else {
        return Ok(Vec::new());
    };
    let Value::Array(items) = roots else {
        return Err(AgentRootError::MissingField);
    };
    let mut seen_ids = BTreeMap::new();
    let mut seen_paths = BTreeMap::new();
    let mut decoded = Vec::with_capacity(items.len());
    for item in items {
        let root = AgentRoot::from_value(item)?;
        if seen_ids.insert(root.id(), ()).is_some() {
            return Err(AgentRootError::DuplicateIdentity);
        }
        if seen_paths.insert(root.path().to_lowercase(), ()).is_some() {
            return Err(AgentRootError::DuplicatePath);
        }
        decoded.push(root);
    }
    Ok(decoded)
}

/// 段编码：始终写出 `roots` 数组；空列表也写空数组。
pub fn agent_roots_to_segment(roots: &[AgentRoot]) -> Value {
    agent_roots_to_segment_preserving(roots, &[])
}

/// 段编码并保留未解析原始条目：编辑有效根不得丢弃无法解析的持久条目。
pub fn agent_roots_to_segment_preserving(
    roots: &[AgentRoot],
    unresolved: &[UnresolvedAgentRoot],
) -> Value {
    let mut items = roots.iter().map(AgentRoot::to_value).collect::<Vec<_>>();
    items.extend(
        unresolved
            .iter()
            .filter_map(|entry| entry.raw.clone())
            .collect::<Vec<_>>(),
    );
    Value::Object(vec![("roots".to_owned(), Value::Array(items))])
}

/// 宽容解码结果：有效根与无法解析项分开保留，不因单条失败丢弃整段。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AgentRootsDecoded {
    pub roots: Vec<AgentRoot>,
    pub unresolved: Vec<UnresolvedAgentRoot>,
}

/// 无法解析的自定义根条目；只保留可展示事实，不生成部分根或授权。
#[derive(Clone, Debug, PartialEq)]
pub struct UnresolvedAgentRoot {
    id: Option<AgentRootId>,
    display_name: Option<String>,
    path: Option<String>,
    error: AgentRootError,
    /// 段解码出的原始条目；运行期解析失败没有原始值，不参与写回保留。
    raw: Option<Value>,
}

impl UnresolvedAgentRoot {
    /// 已解码根在真实目录解析阶段失败时沿用根身份与名称。
    pub fn from_root(root: &AgentRoot, error: AgentRootError) -> Self {
        Self {
            id: Some(root.id()),
            display_name: Some(root.display_name().to_owned()),
            path: Some(root.path().to_owned()),
            error,
            raw: None,
        }
    }

    fn from_value(value: &Value, error: AgentRootError) -> Self {
        let id = value
            .get("id")
            .and_then(Value::as_str)
            .and_then(|id| id.parse::<AgentRootId>().ok());
        let display_name = value
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.trim().is_empty())
            .map(str::to_owned);
        let path = value.get("path").and_then(Value::as_str).map(str::to_owned);
        Self {
            id,
            display_name,
            path,
            error,
            raw: Some(value.clone()),
        }
    }

    pub fn id(&self) -> Option<AgentRootId> {
        self.id
    }

    pub fn display_name(&self) -> Option<&str> {
        self.display_name.as_deref()
    }

    pub fn path(&self) -> Option<&str> {
        self.path.as_deref()
    }

    pub const fn error(&self) -> AgentRootError {
        self.error
    }

    /// 是否来自持久段原始条目；仅此类条目可写回保留。
    pub fn has_raw_entry(&self) -> bool {
        self.raw.is_some()
    }
}

/// 宽容段解码：结构非法整段拒绝；单条非法保留为未解析项并继续解析其余条目。
pub fn agent_roots_from_segment_lenient(
    value: Option<&Value>,
) -> Result<AgentRootsDecoded, AgentRootError> {
    let Some(value) = value else {
        return Ok(AgentRootsDecoded::default());
    };
    if !matches!(value, Value::Object(_)) {
        return Err(AgentRootError::MissingField);
    }
    let Some(roots) = value.get("roots") else {
        return Ok(AgentRootsDecoded::default());
    };
    let Value::Array(items) = roots else {
        return Err(AgentRootError::MissingField);
    };
    let mut decoded = AgentRootsDecoded::default();
    let mut seen_ids = BTreeMap::new();
    let mut seen_paths = BTreeMap::new();
    for item in items {
        match AgentRoot::from_value(item) {
            Ok(root) => {
                if seen_ids.insert(root.id(), ()).is_some() {
                    decoded.unresolved.push(UnresolvedAgentRoot::from_value(
                        item,
                        AgentRootError::DuplicateIdentity,
                    ));
                    continue;
                }
                if seen_paths.insert(root.path().to_lowercase(), ()).is_some() {
                    decoded.unresolved.push(UnresolvedAgentRoot::from_value(
                        item,
                        AgentRootError::DuplicatePath,
                    ));
                    continue;
                }
                decoded.roots.push(root);
            }
            Err(error) => decoded
                .unresolved
                .push(UnresolvedAgentRoot::from_value(item, error)),
        }
    }
    Ok(decoded)
}

fn validate_name(name: &str) -> Result<(), AgentRootError> {
    if name.trim().is_empty() {
        return Err(AgentRootError::EmptyName);
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(AgentRootError::NameTooLong);
    }
    Ok(())
}

/// 词法校验：绝对路径、无父级组件、无控制字符；真实查重由服务层负责。
fn validate_path(path: &str) -> Result<(), AgentRootError> {
    if path.is_empty() || path.chars().any(char::is_control) {
        return Err(AgentRootError::InvalidPath);
    }
    let bytes = path.as_bytes();
    let has_drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/');
    let rooted = path.starts_with('\\') || path.starts_with('/');
    if !has_drive && !rooted {
        return Err(AgentRootError::InvalidPath);
    }
    if path.split(['\\', '/']).any(|component| component == "..") {
        return Err(AgentRootError::InvalidPath);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{
        AgentRoot, AgentRootCapabilities, AgentRootError, builtin_agent_root_writes_from_segment,
        builtin_agent_root_writes_to_segment,
    };
    use crate::identity::AgentRootId;
    use crate::json::Value;

    fn root_id() -> AgentRootId {
        AgentRootId::from_bytes([
            0x01, 0x8f, 0x2f, 0x7c, 0x8f, 0x5a, 0x7c, 0x3d, 0x9e, 0x2b, 0x4a, 0x6f, 0x8c, 0x1d,
            0x0e, 0x2b,
        ])
        .unwrap()
    }

    fn second_root_id() -> AgentRootId {
        AgentRootId::from_bytes([
            0x01, 0x8f, 0x2f, 0x7c, 0x8f, 0x5a, 0x7c, 0x3d, 0x9e, 0x2b, 0x4a, 0x6f, 0x8c, 0x1d,
            0x0e, 0x2c,
        ])
        .unwrap()
    }

    /// 新根默认只读且禁止终端；写与终端必须显式开启。
    #[test]
    fn agent_root_defaults_to_read_only() {
        let root =
            AgentRoot::custom(root_id(), "工作区".to_owned(), r"C:\work".to_owned()).unwrap();
        assert_eq!(root.capabilities(), AgentRootCapabilities::READ_ONLY);
        assert!(!root.capabilities().allows_write());
        assert!(!root.capabilities().allows_terminal());
    }

    /// 名称与词法路径在构造时校验，非法输入不生成根。
    #[test]
    fn agent_root_rejects_invalid_name_and_path() {
        for name in ["", "   ", &"x".repeat(65)] {
            assert!(
                AgentRoot::custom(root_id(), name.to_owned(), r"C:\work".to_owned()).is_err(),
                "{name:?} 必须被拒绝"
            );
        }
        for path in ["relative/path", r"C:\work\..\secret", "C:/work/\0bad", ""] {
            assert!(
                AgentRoot::custom(root_id(), "工作区".to_owned(), path.to_owned()).is_err(),
                "{path:?} 必须被拒绝"
            );
        }
    }

    /// JSON 往返保真，能力位独立保存。
    #[test]
    fn agent_root_roundtrips_through_json() {
        let root = AgentRoot::custom(root_id(), "工作区".to_owned(), r"C:\work".to_owned())
            .unwrap()
            .with_capabilities(AgentRootCapabilities {
                write: true,
                terminal: false,
            });
        let value = root.to_value();
        let decoded = AgentRoot::from_value(&value).unwrap();
        assert_eq!(decoded, root);
        assert_eq!(decoded.id(), root.id());
        assert_eq!(decoded.path(), r"C:\work");
        assert!(decoded.capabilities().write);
        assert!(!decoded.capabilities().terminal);
    }

    /// 改路径可用新身份或复用原身份，新根回到默认只读。
    #[test]
    fn agent_root_path_change_resets_capabilities_for_any_identity() {
        let root = AgentRoot::custom(root_id(), "工作区".to_owned(), r"C:\work".to_owned())
            .unwrap()
            .with_capabilities(AgentRootCapabilities {
                write: true,
                terminal: true,
            });
        let moved = root
            .with_path(second_root_id(), r"D:\work".to_owned())
            .unwrap();
        assert_ne!(moved.id(), root.id());
        assert_eq!(moved.path(), r"D:\work");
        assert_eq!(moved.display_name(), root.display_name());
        assert_eq!(
            moved.capabilities(),
            AgentRootCapabilities::READ_ONLY,
            "改路径后新根必须回到默认只读"
        );
        let relocated = root.with_path(root_id(), r"D:\work".to_owned()).unwrap();
        assert_eq!(relocated.id(), root.id());
        assert_eq!(relocated.path(), r"D:\work");
        assert_eq!(relocated.capabilities(), AgentRootCapabilities::READ_ONLY);
        assert!(root.with_path(root_id(), "relative".to_owned()).is_err());
    }

    /// 段往返保真；缺失段与缺失 roots 都视为空配置。
    /// 单条非法不丢弃其余根；未解析项保留可展示事实供「未发现」组与设置页提示。
    #[test]
    fn agent_root_segment_lenient_preserves_valid_and_unresolved_items() {
        use super::agent_roots_from_segment_lenient;

        let valid =
            AgentRoot::custom(root_id(), "工作区".to_owned(), r"C:\work".to_owned()).unwrap();
        let segment = Value::Object(vec![(
            "roots".to_owned(),
            Value::Array(vec![
                valid.to_value(),
                Value::Object(vec![
                    ("id".to_owned(), Value::String("not-an-id".to_owned())),
                    ("name".to_owned(), Value::String("坏根".to_owned())),
                    ("path".to_owned(), Value::String("relative".to_owned())),
                ]),
            ]),
        )]);
        let decoded = agent_roots_from_segment_lenient(Some(&segment)).unwrap();
        assert_eq!(decoded.roots, vec![valid]);
        assert_eq!(decoded.unresolved.len(), 1);
        let unresolved = &decoded.unresolved[0];
        assert_eq!(unresolved.display_name(), Some("坏根"));
        assert_eq!(unresolved.path(), Some("relative"));
        assert_eq!(unresolved.id(), None);

        let invalid_shape = Value::Object(vec![("roots".to_owned(), Value::Bool(true))]);
        assert!(agent_roots_from_segment_lenient(Some(&invalid_shape)).is_err());
    }

    #[test]
    fn agent_root_segment_roundtrips_and_defaults_empty() {
        use super::{agent_roots_from_segment, agent_roots_to_segment};

        assert!(agent_roots_from_segment(None).unwrap().is_empty());
        assert!(
            agent_roots_from_segment(Some(&Value::empty_object()))
                .unwrap()
                .is_empty()
        );
        let root = AgentRoot::custom(root_id(), "工作区".to_owned(), r"C:\work".to_owned())
            .unwrap()
            .with_capabilities(AgentRootCapabilities {
                write: true,
                terminal: true,
            });
        let segment = agent_roots_to_segment(std::slice::from_ref(&root));
        assert_eq!(
            agent_roots_from_segment(Some(&segment)).unwrap(),
            vec![root]
        );
        assert_eq!(
            agent_roots_to_segment(&[]),
            Value::Object(vec![("roots".to_owned(), Value::Array(Vec::new()))])
        );
    }

    /// 保留原始未解析条目：编辑有效根后的段编码不得丢弃无法解析的持久项。
    #[test]
    fn agent_root_segment_preserving_keeps_unresolved_raw_entries() {
        use super::{agent_roots_from_segment_lenient, agent_roots_to_segment_preserving};

        let valid =
            AgentRoot::custom(root_id(), "工作区".to_owned(), r"C:\work".to_owned()).unwrap();
        let bad = Value::Object(vec![
            ("id".to_owned(), Value::String("not-an-id".to_owned())),
            ("name".to_owned(), Value::String("坏根".to_owned())),
        ]);
        let segment = Value::Object(vec![(
            "roots".to_owned(),
            Value::Array(vec![valid.to_value(), bad.clone()]),
        )]);
        let decoded = agent_roots_from_segment_lenient(Some(&segment)).unwrap();
        assert_eq!(decoded.unresolved.len(), 1);
        assert!(decoded.unresolved[0].has_raw_entry());
        let edited = valid.clone().with_capabilities(AgentRootCapabilities {
            write: true,
            terminal: false,
        });
        let encoded =
            agent_roots_to_segment_preserving(std::slice::from_ref(&edited), &decoded.unresolved);
        let encoded_text = crate::json::to_string_pretty(&encoded);
        assert!(encoded_text.contains("not-an-id"), "{encoded_text}");
        let redecoded = agent_roots_from_segment_lenient(Some(&encoded)).unwrap();
        assert_eq!(redecoded.roots, vec![edited]);
        assert_eq!(redecoded.unresolved.len(), 1);
        assert_eq!(redecoded.unresolved[0].display_name(), Some("坏根"));
    }

    /// 段结构非法或元素残缺时整段拒绝，不返回部分根。
    #[test]
    fn agent_root_segment_rejects_malformed() {
        use super::agent_roots_from_segment;

        let wrong_shape = Value::Object(vec![(
            "roots".to_owned(),
            Value::String("not-an-array".to_owned()),
        )]);
        assert!(agent_roots_from_segment(Some(&wrong_shape)).is_err());

        let partial = Value::Object(vec![(
            "roots".to_owned(),
            Value::Array(vec![Value::empty_object()]),
        )]);
        assert_eq!(
            agent_roots_from_segment(Some(&partial)).unwrap_err(),
            AgentRootError::MissingField
        );
    }

    /// 域外段读取只放行白名单段；注册表段不能经此绕过字段校验。
    #[test]
    fn external_segment_reads_only_whitelisted_segments() {
        use super::{AGENT_ROOTS_SEGMENT, agent_roots_from_segment};
        use crate::RawSettings;

        let raw = RawSettings::from_json_bytes(
            br#"{"agent_roots":{"roots":[]},"appearance":{"theme":"linear"}}"#,
        );
        assert!(raw.external_segment(AGENT_ROOTS_SEGMENT).is_some());
        assert!(raw.external_segment("appearance").is_none());
        assert!(
            agent_roots_from_segment(raw.external_segment(AGENT_ROOTS_SEGMENT))
                .unwrap()
                .is_empty()
        );
    }

    /// 解码必须拒绝缺字段与非法值，不生成部分根。
    #[test]
    fn agent_root_decode_rejects_partial_values() {
        let missing = Value::Object(vec![(
            "id".to_owned(),
            Value::String(root_id().to_string()),
        )]);
        assert_eq!(
            AgentRoot::from_value(&missing).unwrap_err(),
            AgentRootError::MissingField
        );
    }

    /// 内置根写能力段：缺失视为全关，非法条目跳过且保留其余有效项。
    #[test]
    fn builtin_write_capabilities_roundtrip_and_skip_invalid_entries() {
        let id = root_id();
        let writes = BTreeMap::from([(id, true)]);
        let value = builtin_agent_root_writes_to_segment(&writes);
        assert_eq!(builtin_agent_root_writes_from_segment(Some(&value)), writes);
        assert!(builtin_agent_root_writes_from_segment(None).is_empty());

        let mixed = Value::Object(vec![(
            "builtin".to_owned(),
            Value::Array(vec![
                Value::Object(vec![
                    ("id".to_owned(), Value::String("not-an-id".to_owned())),
                    ("write".to_owned(), Value::Bool(true)),
                ]),
                Value::Object(vec![
                    ("id".to_owned(), Value::String(id.to_string())),
                    ("write".to_owned(), Value::String("yes".to_owned())),
                ]),
                Value::Object(vec![
                    ("id".to_owned(), Value::String(id.to_string())),
                    ("write".to_owned(), Value::Bool(true)),
                ]),
            ]),
        )]);
        assert_eq!(builtin_agent_root_writes_from_segment(Some(&mixed)), writes);
    }
}

#[cfg(test)]
mod segment_invariant_tests {
    use super::*;

    #[test]
    fn non_object_agent_roots_segment_is_rejected() {
        for bad in [
            Value::Number(5.0),
            Value::Null,
            Value::Array(Vec::new()),
            Value::String("oops".to_owned()),
        ] {
            assert_eq!(
                agent_roots_from_segment(Some(&bad)),
                Err(AgentRootError::MissingField)
            );
            assert_eq!(
                agent_roots_from_segment_lenient(Some(&bad)),
                Err(AgentRootError::MissingField)
            );
        }
        assert_eq!(agent_roots_from_segment(None), Ok(Vec::new()));
        assert_eq!(
            agent_roots_from_segment(Some(&Value::empty_object())),
            Ok(Vec::new())
        );
    }
}

#[cfg(test)]
mod duplicate_identity_tests {
    use super::*;

    fn root_id(sequence: u8) -> AgentRootId {
        let mut bytes = [
            0x01, 0x8f, 0x2f, 0x7c, 0x8f, 0x5a, 0x7c, 0x3d, 0x9e, 0x2b, 0x4a, 0x6f, 0x8c, 0x1d,
            0x0e, 0x2c,
        ];
        bytes[15] = sequence;
        AgentRootId::from_bytes(bytes).unwrap()
    }

    fn root_value(id: AgentRootId, path: &str) -> Value {
        AgentRoot::custom(id, format!("root-{path}"), path.to_owned())
            .unwrap()
            .to_value()
    }

    #[test]
    fn duplicate_identity_or_path_is_rejected_in_segment() {
        let duplicate_id = Value::Object(vec![(
            "roots".to_owned(),
            Value::Array(vec![
                root_value(root_id(1), r"C:\a"),
                root_value(root_id(1), r"C:\b"),
            ]),
        )]);
        assert_eq!(
            agent_roots_from_segment(Some(&duplicate_id)),
            Err(AgentRootError::DuplicateIdentity)
        );
        let lenient = agent_roots_from_segment_lenient(Some(&duplicate_id)).unwrap();
        assert_eq!(lenient.roots.len(), 1);
        assert_eq!(lenient.unresolved.len(), 1);
        assert_eq!(
            lenient.unresolved[0].error(),
            AgentRootError::DuplicateIdentity
        );

        let duplicate_path = Value::Object(vec![(
            "roots".to_owned(),
            Value::Array(vec![
                root_value(root_id(1), r"C:\a"),
                root_value(root_id(2), r"c:\A"),
            ]),
        )]);
        assert_eq!(
            agent_roots_from_segment(Some(&duplicate_path)),
            Err(AgentRootError::DuplicatePath)
        );
    }
}
