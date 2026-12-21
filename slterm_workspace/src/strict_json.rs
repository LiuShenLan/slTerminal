//! 严格 JSON 辅助单源：重复键检测、必需可空字段、对象值构造与版本信封。
//!
//! 只服务严格解码与无损编码路径；宽容/丢失内容的恢复语义不得调用本模块替代。

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::de::{MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::Value;

/// 只验证 JSON 结构与每一层对象的字段唯一性，不保留不可信内容。
struct UniqueJson;

impl<'de> Deserialize<'de> for UniqueJson {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_any(UniqueJsonVisitor)
    }
}

struct UniqueJsonVisitor;

impl<'de> Visitor<'de> for UniqueJsonVisitor {
    type Value = UniqueJson;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("字段唯一的 JSON")
    }

    fn visit_bool<E>(self, _value: bool) -> Result<Self::Value, E> {
        Ok(UniqueJson)
    }

    fn visit_i64<E>(self, _value: i64) -> Result<Self::Value, E> {
        Ok(UniqueJson)
    }

    fn visit_u64<E>(self, _value: u64) -> Result<Self::Value, E> {
        Ok(UniqueJson)
    }

    fn visit_f64<E>(self, _value: f64) -> Result<Self::Value, E> {
        Ok(UniqueJson)
    }

    fn visit_str<E>(self, _value: &str) -> Result<Self::Value, E> {
        Ok(UniqueJson)
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E> {
        Ok(UniqueJson)
    }

    fn visit_seq<A>(self, mut sequence: A) -> Result<Self::Value, A::Error>
    where
        A: SeqAccess<'de>,
    {
        while sequence.next_element::<UniqueJson>()?.is_some() {}
        Ok(UniqueJson)
    }

    fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        let mut keys = BTreeSet::new();
        while let Some(key) = map.next_key::<String>()? {
            if !keys.insert(key) {
                return Err(serde::de::Error::custom("JSON 字段重复"));
            }
            map.next_value::<UniqueJson>()?;
        }
        Ok(UniqueJson)
    }
}

/// 文本含重复字段或不是合法 JSON 时返回 true。
pub fn has_duplicate_json_keys(text: &str) -> bool {
    serde_json::from_str::<UniqueJson>(text).is_err()
}

/// 版本化信封的公共前导字段；未知字段保持忽略。
#[derive(Deserialize)]
struct VersionedEnvelope {
    version: u64,
    kind: String,
}

/// 解析 `{version, kind}` 信封；返回 `None` 表示结构非法。
pub fn parse_envelope(text: &str) -> Option<(u64, String)> {
    let envelope: VersionedEnvelope = serde_json::from_str(text).ok()?;
    Some((envelope.version, envelope.kind))
}

/// 区分字段缺失与显式 null：只有缺失由外层默认值表示。
pub fn deserialize_present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

/// 带自定义反序列化的 Option 默认关闭缺字段隐式 None，null 仍表示无值。
pub fn deserialize_required_option<'de, T, D>(deserializer: D) -> Result<Option<T>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Option::<T>::deserialize(deserializer)
}

/// 以固定键序构造 JSON 对象值。
pub fn object_value(object: BTreeMap<&'static str, Value>) -> Value {
    Value::Object(
        object
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
    )
}
