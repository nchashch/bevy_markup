//! Read-only template value tree ([`TemplateValue`]) supplied by Rust via
//! `TemplateContext`.

use std::collections::BTreeMap;

use serde::ser::{Serialize, SerializeMap, SerializeSeq, Serializer};

/// A finite, read-only data value supplied by Rust via `TemplateContext`.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum TemplateValue {
    #[default]
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    List(Vec<TemplateValue>),
    Map(BTreeMap<String, TemplateValue>),
}

impl TemplateValue {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Int(n) => Some(*n),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Float(f) => Some(*f),
            Self::Int(n) => Some(*n as f64),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_list(&self) -> Option<&[TemplateValue]> {
        match self {
            Self::List(list) => Some(list),
            _ => None,
        }
    }

    pub fn as_map(&self) -> Option<&BTreeMap<String, TemplateValue>> {
        match self {
            Self::Map(map) => Some(map),
            _ => None,
        }
    }

    /// Jinja/Python-style truthiness.
    pub fn is_true(&self) -> bool {
        match self {
            Self::Null => false,
            Self::Bool(b) => *b,
            Self::Int(n) => *n != 0,
            Self::Float(f) => *f != 0.0 && !f.is_nan(),
            Self::Str(s) => !s.is_empty(),
            Self::List(l) => !l.is_empty(),
            Self::Map(m) => !m.is_empty(),
        }
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }

    pub fn len(&self) -> Option<usize> {
        match self {
            Self::Str(s) => Some(s.chars().count()),
            Self::List(l) => Some(l.len()),
            Self::Map(m) => Some(m.len()),
            _ => None,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len().is_some_and(|n| n == 0)
    }

    pub fn get(&self, key: &str) -> Option<&TemplateValue> {
        match self {
            Self::Map(map) => map.get(key),
            _ => None,
        }
    }

    pub fn index(&self, idx: usize) -> Option<&TemplateValue> {
        match self {
            Self::List(list) => list.get(idx),
            _ => None,
        }
    }
}

impl From<bool> for TemplateValue {
    fn from(v: bool) -> Self {
        Self::Bool(v)
    }
}
impl From<i64> for TemplateValue {
    fn from(v: i64) -> Self {
        Self::Int(v)
    }
}
impl From<i32> for TemplateValue {
    fn from(v: i32) -> Self {
        Self::Int(v as i64)
    }
}
impl From<usize> for TemplateValue {
    fn from(v: usize) -> Self {
        Self::Int(i64::try_from(v).unwrap_or(i64::MAX))
    }
}
impl From<f64> for TemplateValue {
    fn from(v: f64) -> Self {
        Self::Float(v)
    }
}
impl From<f32> for TemplateValue {
    fn from(v: f32) -> Self {
        Self::Float(v as f64)
    }
}
impl From<String> for TemplateValue {
    fn from(v: String) -> Self {
        Self::Str(v)
    }
}
impl From<&str> for TemplateValue {
    fn from(v: &str) -> Self {
        Self::Str(v.to_owned())
    }
}
impl From<Vec<TemplateValue>> for TemplateValue {
    fn from(v: Vec<TemplateValue>) -> Self {
        Self::List(v)
    }
}
impl From<BTreeMap<String, TemplateValue>> for TemplateValue {
    fn from(v: BTreeMap<String, TemplateValue>) -> Self {
        Self::Map(v)
    }
}

impl From<serde_json::Value> for TemplateValue {
    fn from(value: serde_json::Value) -> Self {
        match value {
            serde_json::Value::Null => Self::Null,
            serde_json::Value::Bool(b) => Self::Bool(b),
            serde_json::Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    Self::Int(i)
                } else if let Some(u) = n.as_u64() {
                    i64::try_from(u).map_or(Self::Float(u as f64), Self::Int)
                } else {
                    n.as_f64()
                        .filter(|f| f.is_finite())
                        .map_or(Self::Null, Self::Float)
                }
            }
            serde_json::Value::String(s) => Self::Str(s),
            serde_json::Value::Array(arr) => Self::List(arr.into_iter().map(Self::from).collect()),
            serde_json::Value::Object(map) => Self::Map(
                map.into_iter()
                    .map(|(k, v)| (k, Self::from(v)))
                    .collect(),
            ),
        }
    }
}

impl Serialize for TemplateValue {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Null => serializer.serialize_unit(),
            Self::Bool(b) => serializer.serialize_bool(*b),
            Self::Int(n) => serializer.serialize_i64(*n),
            Self::Float(f) => {
                if f.is_finite() {
                    serializer.serialize_f64(*f)
                } else {
                    serializer.serialize_unit()
                }
            }
            Self::Str(s) => serializer.serialize_str(s),
            Self::List(list) => {
                let mut seq = serializer.serialize_seq(Some(list.len()))?;
                for item in list {
                    seq.serialize_element(item)?;
                }
                seq.end()
            }
            Self::Map(map) => {
                let mut m = serializer.serialize_map(Some(map.len()))?;
                for (k, v) in map {
                    m.serialize_entry(k, v)?;
                }
                m.end()
            }
        }
    }
}

/// Converts any `Serialize` value into a [`TemplateValue`] (returns
/// [`TemplateValue::Null`] if serialization fails).
pub fn to_template_value<T: Serialize + ?Sized>(value: &T) -> TemplateValue {
    serde_json::to_value(value).map_or(TemplateValue::Null, TemplateValue::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accessors_truthiness_and_indexing() {
        let null = TemplateValue::Null;
        assert!(null.is_null());
        assert!(!null.is_true());
        assert_eq!(null.as_str(), None);
        assert_eq!(null.as_i64(), None);
        assert_eq!(null.as_f64(), None);
        assert_eq!(null.as_bool(), None);
        assert_eq!(null.as_list(), None);
        assert_eq!(null.as_map(), None);
        assert_eq!(null.len(), None);
        assert!(!null.is_empty());
        assert_eq!(null.get("k"), None);
        assert_eq!(null.index(0), None);

        let b_true = TemplateValue::from(true);
        let b_false = TemplateValue::from(false);
        assert_eq!(b_true.as_bool(), Some(true));
        assert!(b_true.is_true());
        assert!(!b_false.is_true());

        let int = TemplateValue::from(42i64);
        assert_eq!(int.as_i64(), Some(42));
        assert_eq!(int.as_f64(), Some(42.0));
        assert!(int.is_true());
        assert!(!TemplateValue::from(0i32).is_true());
        assert_eq!(TemplateValue::from(7usize).as_i64(), Some(7));

        let flt = TemplateValue::from(2.5f64);
        assert_eq!(flt.as_f64(), Some(2.5));
        assert!(flt.is_true());
        assert!(!TemplateValue::from(0.0f32).is_true());
        assert!(!TemplateValue::Float(f64::NAN).is_true());

        let s = TemplateValue::from("hé");
        assert_eq!(s.as_str(), Some("hé"));
        assert_eq!(s.len(), Some(2));
        assert!(!s.is_empty());
        assert!(s.is_true());
        let empty_s = TemplateValue::from(String::new());
        assert!(empty_s.is_empty());
        assert!(!empty_s.is_true());

        let list = TemplateValue::from(vec![TemplateValue::from(1i64), TemplateValue::from("x")]);
        assert_eq!(list.as_list().map(<[_]>::len), Some(2));
        assert_eq!(list.len(), Some(2));
        assert!(!list.is_empty());
        assert!(list.is_true());
        assert_eq!(list.index(1).and_then(TemplateValue::as_str), Some("x"));
        assert_eq!(list.index(5), None);
        assert!(TemplateValue::from(Vec::<TemplateValue>::new()).is_empty());

        let mut map = BTreeMap::new();
        map.insert("a".to_owned(), TemplateValue::from(10i64));
        let mv = TemplateValue::from(map);
        assert_eq!(mv.as_map().map(BTreeMap::len), Some(1));
        assert_eq!(mv.len(), Some(1));
        assert!(mv.is_true());
        assert_eq!(mv.get("a").and_then(TemplateValue::as_i64), Some(10));
        assert_eq!(mv.get("missing"), None);
        assert!(!TemplateValue::from(BTreeMap::new()).is_true());
    }

    #[test]
    fn serde_json_and_serialize_round_trip() {
        let large_u64 = serde_json::json!(u64::MAX);
        let tv = TemplateValue::from(large_u64);
        assert!(matches!(tv, TemplateValue::Float(_)));

        let mut map = BTreeMap::new();
        map.insert("null".into(), TemplateValue::Null);
        map.insert("bool".into(), TemplateValue::Bool(true));
        map.insert("int".into(), TemplateValue::Int(-5));
        map.insert("float".into(), TemplateValue::Float(1.5));
        map.insert("nan".into(), TemplateValue::Float(f64::NAN));
        map.insert("str".into(), TemplateValue::Str("hi".into()));
        map.insert(
            "list".into(),
            TemplateValue::List(vec![TemplateValue::Int(1), TemplateValue::Bool(false)]),
        );
        let root = TemplateValue::Map(map);
        let json = serde_json::to_value(&root).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "null": null,
                "bool": true,
                "int": -5,
                "float": 1.5,
                "nan": null,
                "str": "hi",
                "list": [1, false]
            })
        );
    }
}
