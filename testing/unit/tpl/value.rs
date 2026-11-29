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
