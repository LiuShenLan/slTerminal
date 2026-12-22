//! ViewState 规范 DTO、所属视图 schema 注册与持久作用域。

use std::collections::BTreeMap;
use std::fmt;

use serde::Deserialize;
use serde_json::Value;
use serde_json::value::RawValue;

use crate::{ProjectId, ViewKey, ViewKeyKind};

const VIEW_STATE_VERSION: u64 = 1;

/// 单个视图状态的原始 JSON 未通过所属 schema 校验。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidViewState;

impl fmt::Display for InvalidViewState {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("视图状态字段或领域值非法")
    }
}

impl std::error::Error for InvalidViewState {}

/// 所属视图 schema 的原始状态解码错误。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewStateDecodeError {
    /// 字段集合、领域值或结构非法。
    Invalid,
    /// 状态自身 DTO 版本过旧；按无记录处理，不属于损坏。
    OutdatedVersion,
    /// 状态自身 DTO 版本超前；保持不可覆盖。
    UnsupportedVersion,
}

/// 按完整 ViewKey 分派的状态解码器。
pub type ViewStateDecoder = fn(&ViewKey, &str) -> Result<Value, ViewStateDecodeError>;
/// 按 schema 可表达范围收敛的最小修复器。
pub type ViewStateRepairer = fn(&ViewKey, &str) -> Result<Value, ViewStateDecodeError>;

/// 所属视图注册的精确状态 schema。
#[derive(Clone, Copy, Debug)]
pub struct ViewStateSchema {
    kind: ViewKeyKind,
    decode: ViewStateDecoder,
    repair: Option<ViewStateRepairer>,
}

impl ViewStateSchema {
    /// 登记封闭视图类型及按完整 ViewKey 分派的原始 JSON 精确解码器。
    pub const fn new(kind: ViewKeyKind, decode: ViewStateDecoder) -> Self {
        Self {
            kind,
            decode,
            repair: None,
        }
    }

    /// 登记 schema 可表达的最小修复器；修复结果仍须通过同一解码器。
    pub const fn with_repair(mut self, repair: ViewStateRepairer) -> Self {
        self.repair = Some(repair);
        self
    }
}

/// 显式拥有的不可变 schema 集合；未登记视图不能扩展持久字段。
#[derive(Debug)]
pub struct ViewStateRegistry {
    schemas: BTreeMap<ViewKeyKind, ViewStateSchema>,
}

/// schema 注册表的构造错误。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewStateRegistryError {
    /// 同一视图类型声明了第二份状态事实。
    DuplicateKind(ViewKeyKind),
}

impl ViewStateRegistry {
    /// 由各所有者显式注册 schema；重复类型立即拒绝，不保留覆盖结果。
    pub fn new(schemas: &[ViewStateSchema]) -> Result<Self, ViewStateRegistryError> {
        let mut registered = BTreeMap::new();
        for schema in schemas {
            if registered.contains_key(&schema.kind) {
                return Err(ViewStateRegistryError::DuplicateKind(schema.kind));
            }
            registered.insert(schema.kind, *schema);
        }
        Ok(Self {
            schemas: registered,
        })
    }

    fn schema(&self, kind: ViewKeyKind) -> Result<ViewStateSchema, ViewStateError> {
        self.schemas
            .get(&kind)
            .copied()
            .ok_or(ViewStateError::UnregisteredKind)
    }
}

impl fmt::Display for ViewStateRegistryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateKind(kind) => write!(formatter, "重复注册 ViewState schema：{kind:?}"),
        }
    }
}

impl std::error::Error for ViewStateRegistryError {}

/// ViewState DTO 的编码、注册或恢复错误。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewStateError {
    /// JSON、版本信封或字段集合不符合当前结构。
    InvalidStructure,
    /// 类型名未进入封闭 ViewKey 注册点。
    UnknownKind,
    /// 信封 DTO 版本不是当前版本。
    UnsupportedVersion,
    /// 所属视图状态自身版本过旧，按无记录处理。
    OutdatedVersion,
    /// 已知视图没有声明持久状态 schema。
    UnregisteredKind,
    /// 所属 schema 拒绝状态字段或领域值。
    InvalidState,
    /// 状态与用于写入、恢复或清理的 ViewKey 身份不同。
    KeyMismatch,
    /// 已构造的规范 JSON 值无法编码。
    Encode,
}

impl fmt::Display for ViewStateError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::InvalidStructure => "ViewState 持久信封结构非法",
            Self::UnknownKind => "未知 ViewState 视图类型",
            Self::UnsupportedVersion => "不支持的 ViewState DTO 版本",
            Self::OutdatedVersion => "视图状态版本过旧",
            Self::UnregisteredKind => "视图未注册 ViewState schema",
            Self::InvalidState => "ViewState 状态字段或领域值非法",
            Self::KeyMismatch => "ViewState 与 ViewKey 身份不匹配",
            Self::Encode => "ViewState 规范 JSON 编码失败",
        })
    }
}

impl std::error::Error for ViewStateError {}

/// 持久状态的生命周期作用域，由 ViewKey 推导而非重复存储。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewStateScope {
    Project(ProjectId),
    Application,
}

/// 启动恢复的分类结果；修复器只能按 schema 可表达范围收敛，不猜测语义。
#[derive(Clone, Debug, PartialEq)]
pub enum ViewStateRecovery {
    Valid(ViewState),
    Repaired(ViewState),
    OutdatedVersion,
    UnsupportedVersion,
    Unrepairable,
}

/// 经所属 schema 校验并绑定完整稳定身份的规范视图状态。
#[derive(Clone, Debug, PartialEq)]
pub struct ViewState {
    key: ViewKey,
    state: Value,
}

impl ViewState {
    /// 使用已登记 schema 校验并规范化内存状态。
    pub fn new(
        key: &ViewKey,
        state: Value,
        registry: &ViewStateRegistry,
    ) -> Result<Self, ViewStateError> {
        let schema = registry.schema(key.kind())?;
        let raw = serde_json::to_string(&state).map_err(|_| ViewStateError::Encode)?;
        let state = (schema.decode)(key, &raw).map_err(|_| ViewStateError::InvalidState)?;
        Ok(Self {
            key: key.clone(),
            state,
        })
    }

    /// 从独立版本的规范 JSON 恢复；schema 直接读取原始状态以拒绝重复字段。
    pub fn from_canonical_json(
        text: &str,
        key: &ViewKey,
        registry: &ViewStateRegistry,
    ) -> Result<Self, ViewStateError> {
        let (kind, identity, dto) = Self::parse_strict_envelope(text)?;
        if identity != *key || kind != key.kind() {
            return Err(ViewStateError::KeyMismatch);
        }
        let schema = registry.schema(kind)?;
        let state = (schema.decode)(key, dto.state.get()).map_err(|error| match error {
            ViewStateDecodeError::Invalid => ViewStateError::InvalidState,
            ViewStateDecodeError::OutdatedVersion => ViewStateError::OutdatedVersion,
            ViewStateDecodeError::UnsupportedVersion => ViewStateError::UnsupportedVersion,
        })?;
        Ok(Self {
            key: key.clone(),
            state,
        })
    }

    fn parse_strict_envelope(
        text: &str,
    ) -> Result<(ViewKeyKind, ViewKey, ViewStateDto), ViewStateError> {
        let (version, envelope_kind) =
            crate::strict_json::parse_envelope(text).ok_or(ViewStateError::InvalidStructure)?;
        if version != VIEW_STATE_VERSION {
            return Err(ViewStateError::UnsupportedVersion);
        }
        let kind = ViewKeyKind::parse(&envelope_kind).ok_or(ViewStateError::UnknownKind)?;
        let dto: ViewStateDto =
            serde_json::from_str(text).map_err(|_| ViewStateError::InvalidStructure)?;
        let identity = ViewKey::from_canonical_json(dto.key.get())
            .map_err(|_| ViewStateError::InvalidStructure)?;
        if identity.kind() != kind {
            return Err(ViewStateError::KeyMismatch);
        }
        Ok((kind, identity, dto))
    }

    /// 恢复并按 schema 修复器收敛最小可表达状态；版本分类不由修复器改写。
    pub fn recover_canonical_json(
        text: &str,
        key: &ViewKey,
        registry: &ViewStateRegistry,
    ) -> ViewStateRecovery {
        match Self::from_canonical_json(text, key, registry) {
            Ok(state) => ViewStateRecovery::Valid(state),
            Err(ViewStateError::OutdatedVersion) => ViewStateRecovery::OutdatedVersion,
            Err(ViewStateError::UnsupportedVersion) => ViewStateRecovery::UnsupportedVersion,
            Err(ViewStateError::InvalidState) => {
                match Self::repair_canonical_json(text, key, registry) {
                    Ok(state) => ViewStateRecovery::Repaired(state),
                    Err(ViewStateDecodeError::UnsupportedVersion) => {
                        ViewStateRecovery::UnsupportedVersion
                    }
                    Err(ViewStateDecodeError::OutdatedVersion) => {
                        ViewStateRecovery::OutdatedVersion
                    }
                    Err(ViewStateDecodeError::Invalid) => ViewStateRecovery::Unrepairable,
                }
            }
            Err(_) => ViewStateRecovery::Unrepairable,
        }
    }

    fn repair_canonical_json(
        text: &str,
        key: &ViewKey,
        registry: &ViewStateRegistry,
    ) -> Result<Self, ViewStateDecodeError> {
        let (kind, identity, dto) =
            Self::parse_strict_envelope(text).map_err(|_| ViewStateDecodeError::Invalid)?;
        if kind != key.kind() || identity != *key {
            return Err(ViewStateDecodeError::Invalid);
        }
        let schema = registry
            .schema(kind)
            .map_err(|_| ViewStateDecodeError::Invalid)?;
        let repair = schema.repair.ok_or(ViewStateDecodeError::Invalid)?;
        let raw_state = dto.state.get();
        if crate::strict_json::has_duplicate_json_keys(raw_state) {
            return Err(ViewStateDecodeError::Invalid);
        }
        let state = repair(key, raw_state)?;
        Self::new(key, state, registry).map_err(|_| ViewStateDecodeError::Invalid)
    }

    /// 序列化为确定键序且可逐字节重放的 JSON。
    pub fn to_canonical_json(&self) -> Result<String, ViewStateError> {
        let key = self
            .key
            .to_canonical_json()
            .map_err(|_| ViewStateError::Encode)?;
        let identity = serde_json::from_str(&key).map_err(|_| ViewStateError::Encode)?;
        let object = BTreeMap::from([
            ("key", identity),
            ("kind", Value::String(self.key.kind().id_str().to_owned())),
            ("state", self.state.clone()),
            ("version", Value::from(VIEW_STATE_VERSION)),
        ]);
        serde_json::to_string(&object).map_err(|_| ViewStateError::Encode)
    }

    /// 返回封闭视图类型。
    pub fn kind(&self) -> ViewKeyKind {
        self.key.kind()
    }

    /// 返回经 schema 规范化的状态值。
    pub const fn state(&self) -> &Value {
        &self.state
    }

    /// 取出状态值，交由所属视图转换为自己的强类型状态。
    pub fn into_state(self) -> Value {
        self.state
    }

    /// 校验完整 ViewKey 绑定并推导生命周期作用域，不重复持久化作用域事实。
    pub fn scope(&self, key: &ViewKey) -> Result<ViewStateScope, ViewStateError> {
        if key != &self.key {
            return Err(ViewStateError::KeyMismatch);
        }
        Ok(key
            .project_id()
            .map_or(ViewStateScope::Application, |project_id| {
                ViewStateScope::Project(project_id)
            }))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ViewStateDto {
    #[serde(rename = "version")]
    _version: u64,
    #[serde(rename = "kind")]
    _kind: String,
    key: Box<RawValue>,
    state: Box<RawValue>,
}

#[cfg(test)]
mod view_state_tests {
    use std::str::FromStr;

    use proptest::prelude::*;
    use serde::{Deserialize, Serialize};
    use serde_json::json;
    use slterm_document::DocumentId;

    use super::*;
    use crate::TerminalId;

    const PROJECT: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2b";
    const TERMINAL: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2c";
    const DOCUMENT: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2d";

    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct TestState {
        persistent: bool,
        position: u64,
    }

    fn decode_test_state(_key: &ViewKey, text: &str) -> Result<Value, ViewStateDecodeError> {
        let state: TestState =
            serde_json::from_str(text).map_err(|_| ViewStateDecodeError::Invalid)?;
        serde_json::to_value(state).map_err(|_| ViewStateDecodeError::Invalid)
    }

    fn registry() -> ViewStateRegistry {
        let schemas = [
            ViewKeyKind::Editor,
            ViewKeyKind::Markdown,
            ViewKeyKind::Diff,
            ViewKeyKind::GitShow,
            ViewKeyKind::Settings,
            ViewKeyKind::SideView,
            ViewKeyKind::AppSettingsOverlay,
        ]
        .map(|kind| ViewStateSchema::new(kind, decode_test_state));
        ViewStateRegistry::new(&schemas).unwrap()
    }

    fn envelope(key: &ViewKey, state: &str) -> String {
        format!(
            r#"{{"key":{},"kind":"{}","state":{state},"version":1}}"#,
            key.to_canonical_json().unwrap(),
            key.kind_str()
        )
    }

    fn project_id() -> ProjectId {
        ProjectId::from_str(PROJECT).unwrap()
    }

    fn document_id() -> DocumentId {
        DocumentId::from_str(DOCUMENT).unwrap()
    }

    fn editor_key() -> ViewKey {
        ViewKey::Editor {
            project_id: project_id(),
            document_id: document_id(),
        }
    }

    /// 注册 schema 的原始状态经精确解码后，以独立版本和确定键序逐字节重放。
    #[test]
    fn view_state_round_trips_registered_schema_with_canonical_json() {
        let registry = registry();
        let expected = r#"{"key":{"document_id":"018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2d","kind":"editor","project_id":"018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2b","version":1},"kind":"editor","state":{"persistent":true,"position":7},"version":1}"#;
        let state = ViewState::new(
            &editor_key(),
            json!({"position":7,"persistent":true}),
            &registry,
        )
        .unwrap();
        assert_eq!(state.kind(), ViewKeyKind::Editor);
        assert_eq!(state.state(), &json!({"persistent":true,"position":7}));
        assert_eq!(state.to_canonical_json().unwrap(), expected);

        let reordered = format!(
            r#"{{"state":{{"position":7,"persistent":true}},"version":1,"key":{},"kind":"editor"}}"#,
            editor_key().to_canonical_json().unwrap()
        );
        let restored =
            ViewState::from_canonical_json(&reordered, &editor_key(), &registry).unwrap();
        assert_eq!(restored, state);
        assert_eq!(restored.to_canonical_json().unwrap(), expected);
        assert_eq!(
            restored.into_state(),
            json!({"persistent":true,"position":7})
        );
    }

    /// 未知视图、版本不支持、未注册 schema 与信封损坏分别报告。
    #[test]
    fn view_state_distinguishes_envelope_failures() {
        let registry = registry();
        assert_eq!(
            ViewState::from_canonical_json(
                r#"{"kind":"future_view","state":{},"version":1}"#,
                &editor_key(),
                &registry,
            ),
            Err(ViewStateError::UnknownKind)
        );
        for version in [0, 2, u64::MAX] {
            let text = format!(r#"{{"kind":"editor","state":{{}},"version":{version}}}"#);
            assert_eq!(
                ViewState::from_canonical_json(&text, &editor_key(), &registry),
                Err(ViewStateError::UnsupportedVersion),
                "{text}"
            );
        }
        for text in [
            String::new(),
            "{".into(),
            "[]".into(),
            r#"{"kind":"editor","version":1}"#.into(),
            r#"{"state":{},"version":1}"#.into(),
            r#"{"kind":"editor","state":{}}"#.into(),
            r#"{"kind":"editor","state":{},"version":"1"}"#.into(),
            r#"{"kind":"editor","state":{},"version":1,"extra":true}"#.into(),
            r#"{"kind":"editor","kind":"editor","state":{},"version":1}"#.into(),
            r#"{"kind":"editor","state":{},"state":{},"version":1}"#.into(),
        ] {
            assert_eq!(
                ViewState::from_canonical_json(&text, &editor_key(), &registry),
                Err(ViewStateError::InvalidStructure),
                "{text}"
            );
        }
        assert_eq!(
            ViewState::from_canonical_json(
                &envelope(
                    &ViewKey::Terminal {
                        project_id: project_id(),
                        terminal_id: TerminalId::from_str(TERMINAL).unwrap(),
                    },
                    r#"{"persistent":true,"position":0}"#,
                ),
                &ViewKey::Terminal {
                    project_id: project_id(),
                    terminal_id: TerminalId::from_str(TERMINAL).unwrap(),
                },
                &registry,
            ),
            Err(ViewStateError::UnregisteredKind)
        );

        for (error, message) in [
            (
                ViewStateError::InvalidStructure,
                "ViewState 持久信封结构非法",
            ),
            (ViewStateError::UnknownKind, "未知 ViewState 视图类型"),
            (
                ViewStateError::UnsupportedVersion,
                "不支持的 ViewState DTO 版本",
            ),
            (
                ViewStateError::UnregisteredKind,
                "视图未注册 ViewState schema",
            ),
            (
                ViewStateError::InvalidState,
                "ViewState 状态字段或领域值非法",
            ),
            (
                ViewStateError::KeyMismatch,
                "ViewState 与 ViewKey 身份不匹配",
            ),
            (ViewStateError::Encode, "ViewState 规范 JSON 编码失败"),
        ] {
            assert_eq!(error.to_string(), message);
        }
    }

    /// 注册表拒绝同一视图类型的第二份 schema，不以后注册覆盖先注册。
    #[test]
    fn view_state_registry_rejects_duplicate_schema() {
        let error = ViewStateRegistry::new(&[
            ViewStateSchema::new(ViewKeyKind::Editor, decode_test_state),
            ViewStateSchema::new(ViewKeyKind::Editor, decode_test_state),
        ])
        .unwrap_err();
        assert_eq!(
            error,
            ViewStateRegistryError::DuplicateKind(ViewKeyKind::Editor)
        );
        assert_eq!(error.to_string(), "重复注册 ViewState schema：Editor");
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        /// 任意完整合法状态均满足规范 JSON 往返与完整整数精度属性。
        #[test]
        fn view_state_properties_round_trip_canonical_json(
            persistent in any::<bool>(),
            position in any::<u64>(),
        ) {
            let registry = registry();
            let state = ViewState::new(
                &editor_key(),
                json!({"position":position,"persistent":persistent}),
                &registry,
            )
            .unwrap();
            prop_assert_eq!(
                state.state(),
                &json!({"persistent":persistent,"position":position})
            );
            let encoded = state.to_canonical_json().unwrap();
            let restored =
                ViewState::from_canonical_json(&encoded, &editor_key(), &registry).unwrap();
            prop_assert_eq!(&restored, &state);
            prop_assert_eq!(restored.to_canonical_json().unwrap(), encoded);
        }
    }
}

#[cfg(test)]
mod view_state_repair_tests {}
