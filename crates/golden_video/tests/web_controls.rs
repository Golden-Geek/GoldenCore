use golden_video::web::{Control, ControlValue};

#[test]
fn accepts_only_the_declared_types_and_values() {
    let controls = Control::parse(
        r#"[
        {"id":"level","label":"Level","type":"number","default":0.5,"min":0.0,"max":1.0},
        {"id":"message","label":"Message","type":"text","default":"🌐","maxLength":2},
        {"id":"mode","label":"Mode","type":"select","default":"green","options":["red","green"]}
    ]"#,
    )
    .unwrap();
    assert!(controls[0].kind.accepts(&ControlValue::Number(1.0)));
    assert!(!controls[0].kind.accepts(&ControlValue::Number(1.1)));
    assert!(!controls[0].kind.accepts(&ControlValue::String("0.5".into())));
    assert!(controls[1].kind.accepts(&ControlValue::String("🌐é".into())));
    assert!(!controls[1].kind.accepts(&ControlValue::String("🌐é!".into())));
    assert!(controls[2].kind.accepts(&ControlValue::String("red".into())));
    assert!(!controls[2].kind.accepts(&ControlValue::String("blue".into())));
}

#[test]
fn rejects_ambiguous_and_invalid_declarations_as_a_whole() {
    let toggle = r#"{"id":"enabled","label":"Enabled","type":"boolean","default":false}"#;
    assert!(Control::parse(&format!("[{toggle},{toggle}]")).is_err());
    assert!(Control::parse(r#"[{"id":"x","label":"X","type":"integer","default":2,"min":0,"max":1}]"#).is_err());
    assert!(Control::parse(r#"[{"id":"x","label":"X","type":"select","default":"a","options":["a","a"]}]"#).is_err());
    assert!(Control::parse(&" ".repeat(30_000)).is_err());
}

#[test]
fn round_trips_points_and_validates_each_coordinate() {
    let controls = Control::parse(
        r#"[{"id":"left-hand","label":"Left Hand","type":"point2d","default":[0.3,0.5],"min":[0,0.1],"max":[1,0.9]}]"#,
    )
    .unwrap();
    let point = &controls[0].kind;
    assert_eq!(point.default_value(), ControlValue::Point2D([0.3, 0.5]));
    let value = serde_json::from_str::<ControlValue>("[1,0.1]").unwrap();
    assert_eq!(value, ControlValue::Point2D([1.0, 0.1]));
    assert!(point.accepts(&value));
    assert!(!point.accepts(&ControlValue::Point2D([0.0, 1.0])));
    assert!(!point.accepts(&ControlValue::Point2D([f64::NAN, 0.5])));
    assert!(!point.accepts(&ControlValue::Number(0.5)));
    assert!(serde_json::from_str::<ControlValue>("[0.5]").is_err());
    assert!(serde_json::from_str::<ControlValue>("[0.5,0.5,0.5]").is_err());
    assert_eq!(
        Control::parse(&serde_json::to_string(&controls).unwrap()).unwrap(),
        controls
    );
    assert!(Control::parse(r#"[{"id":"x","label":"X","type":"point2d","default":[0,0],"min":[0,1]}]"#).is_err());
}
