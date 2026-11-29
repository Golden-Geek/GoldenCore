use super::*;

#[test]
fn normalized_corners_never_send_a_pixel_past_the_viewport() {
    let extent = Extent2D::new(1920, 1080).unwrap();
    let event = State::default().pointer(extent, [1.0, -0.5], Modifiers::default());
    assert_eq!((event.x, event.y), (1919, 0));
    let event = State::default().pointer(extent, [0.25, 0.5], Modifiers::default());
    assert_eq!((event.x, event.y), (480, 540));
}

#[test]
fn physical_keys_survive_a_logical_key_change_and_release_on_blur() {
    let mut keyboard = Keyboard::default();
    let numpad = Some("NumpadEnter");
    let main = Some("Enter");
    let plain = Modifiers::default();
    let shift = Modifiers { shift: true, ..plain };
    let main_press = keyboard
        .transition(13, main, Some("Enter"), plain, true, false)
        .unwrap();
    let keypad_press = keyboard
        .transition(13, numpad, Some("Enter"), shift, true, false)
        .unwrap();
    assert_ne!(main_press.native_key_code, keypad_press.native_key_code);
    assert_eq!(
        keypad_press.modifiers & Flags::EVENTFLAG_IS_KEY_PAD.0 as u32,
        Flags::EVENTFLAG_IS_KEY_PAD.0 as u32
    );
    keyboard
        .transition(13, main, Some("Enter"), shift, false, false)
        .unwrap();
    keyboard
        .transition(65, Some("KeyA"), Some("a"), plain, true, false)
        .unwrap();
    keyboard
        .transition(81, Some("KeyA"), Some("q"), plain, false, false)
        .unwrap();
    let [release]: [KeyEvent; 1] = keyboard.release_all().collect::<Vec<_>>().try_into().ok().unwrap();
    assert_eq!(release.type_, KeyEventType::KEYUP);
    assert_eq!(release.native_key_code, keypad_press.native_key_code);
    assert_eq!(release.modifiers, Flags::EVENTFLAG_IS_KEY_PAD.0 as u32);
    assert!(keyboard.release_all().next().is_none());
}

#[test]
fn macos_character_fields_distinguish_flags_changed_shortcuts_and_dead_keys() {
    use keyboard::mac_characters;
    assert_eq!(mac_characters("MetaRight", Some("Meta"), 91), (0, 0));
    assert_eq!(mac_characters("KeyA", Some("a"), 65), (97, 97));
    assert_eq!(mac_characters("NumpadEnter", Some("Enter"), 13), (3, 3));
    assert_eq!(mac_characters("ArrowLeft", Some("ArrowLeft"), 37), (0xf702, 0xf702));
    assert_eq!(mac_characters("KeyE", Some("Dead"), 69), (0, 101));
}
