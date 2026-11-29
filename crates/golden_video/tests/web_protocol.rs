use golden_video::web::{FrameTransport, Input};

#[test]
fn chromium_adapter_argument_places_the_signed_high_word_first() {
    let transport = FrameTransport::D3d11 {
        low: u32::MAX,
        high: -3,
    };
    assert_eq!(transport.helper_arguments(), ["--use-adapter-luid=-3,4294967295"]);
}

#[test]
fn previous_key_records_remain_valid_without_dom_fields() {
    let previous = serde_json::json!({
        "kind": "key",
        "windows_code": 13,
        "modifiers": { "shift": false, "control": true, "alt": false, "meta": false },
        "down": true,
        "repeat": false
    });
    let key = serde_json::from_value::<Input>(previous.clone()).unwrap();
    assert!(matches!(
        &key,
        Input::Key {
            code: None,
            key: None,
            ..
        }
    ));
    assert_eq!(serde_json::to_value(key).unwrap(), previous);
}
