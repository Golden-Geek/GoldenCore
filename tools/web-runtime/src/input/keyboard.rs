use std::collections::BTreeMap;

use cef::{KeyEvent, KeyEventType, sys::cef_event_flags_t as Flags};
use golden_video::web::Modifiers;

use super::{keyboard_codes::KEYS, modifier_flags};

#[derive(Default)]
pub(super) struct Keyboard {
    held: BTreeMap<KeyId, KeyEvent>,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum KeyId {
    Physical(&'static str),
    Virtual(u16),
}

type Position = (&'static str, u16, u16, u16);

impl Keyboard {
    pub fn transition(
        &mut self,
        windows_code: u16,
        code: Option<&str>,
        key: Option<&str>,
        modifiers: Modifiers,
        down: bool,
        repeat: bool,
    ) -> Option<KeyEvent> {
        if windows_code > 255 {
            return None;
        }
        let position = code.and_then(key_position);
        let physical = position.map(|entry| entry.0);
        let id = physical.map_or(KeyId::Virtual(windows_code), KeyId::Physical);
        let mut event = native_event(windows_code, position, key)?;
        let location = location_flags(physical);
        let repeat = if repeat { Flags::EVENTFLAG_IS_REPEAT.0 as u32 } else { 0 };
        event.type_ = if down {
            KeyEventType::RAWKEYDOWN
        } else {
            KeyEventType::KEYUP
        };
        event.modifiers = modifier_flags(modifiers) | location | repeat;
        event.is_system_key = i32::from(cfg!(windows) && modifiers.alt);
        if down {
            self.held.insert(id, event.clone());
        } else {
            self.held.remove(&id);
        }
        Some(event)
    }

    pub fn release_all(&mut self) -> impl Iterator<Item = KeyEvent> {
        std::mem::take(&mut self.held).into_iter().map(|(id, mut event)| {
            event.type_ = KeyEventType::KEYUP;
            event.is_system_key = 0;
            event.modifiers = match id {
                KeyId::Physical(code) => location_flags(Some(code)),
                KeyId::Virtual(_) => 0,
            };
            event
        })
    }
}

fn key_position(code: &str) -> Option<Position> {
    KEYS.binary_search_by_key(&code, |position| position.0)
        .ok()
        .map(|index| KEYS[index])
}

fn native_event(virtual_key: u16, position: Option<Position>, key: Option<&str>) -> Option<KeyEvent> {
    #[cfg(not(target_os = "macos"))]
    let _ = key;
    #[cfg(target_os = "macos")]
    let position = position.or_else(|| key_position(&mac_legacy_code(virtual_key)?));
    #[cfg(windows)]
    let native = position.map_or(0, |(_, scan, _, _)| scan);
    #[cfg(target_os = "linux")]
    let native = position.map_or(0, |(_, _, xkb, _)| xkb);
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    let native = 0;
    #[cfg(not(target_os = "macos"))]
    if virtual_key == 0 {
        return None;
    }
    #[cfg(target_os = "macos")]
    let (physical, _, _, native) = position.filter(|entry| entry.3 != u16::MAX)?;
    let event = KeyEvent {
        windows_key_code: virtual_key.into(),
        native_key_code: native.into(),
        ..Default::default()
    };
    #[cfg(target_os = "macos")]
    let event = {
        let (character, unmodified_character) = mac_characters(physical, key, virtual_key);
        KeyEvent {
            character,
            unmodified_character,
            ..event
        }
    };
    Some(event)
}

fn location_flags(code: Option<&str>) -> u32 {
    match code {
        Some(code) if code.starts_with("Numpad") => Flags::EVENTFLAG_IS_KEY_PAD.0 as u32,
        Some("ShiftLeft" | "ControlLeft" | "AltLeft" | "MetaLeft") => Flags::EVENTFLAG_IS_LEFT.0 as u32,
        Some("ShiftRight" | "ControlRight" | "AltRight" | "MetaRight") => Flags::EVENTFLAG_IS_RIGHT.0 as u32,
        _ => 0,
    }
}

#[cfg(target_os = "macos")]
fn mac_legacy_code(virtual_key: u16) -> Option<String> {
    match virtual_key {
        65..=90 => Some(format!("Key{}", char::from(virtual_key as u8))),
        48..=57 => Some(format!("Digit{}", char::from(virtual_key as u8))),
        112..=131 => Some(format!("F{}", virtual_key - 111)),
        8 => Some("Backspace".into()),
        9 => Some("Tab".into()),
        13 => Some("Enter".into()),
        27 => Some("Escape".into()),
        32 => Some("Space".into()),
        37 => Some("ArrowLeft".into()),
        38 => Some("ArrowUp".into()),
        39 => Some("ArrowRight".into()),
        40 => Some("ArrowDown".into()),
        46 => Some("Delete".into()),
        _ => None,
    }
}

#[cfg(any(target_os = "macos", test))]
pub(super) fn mac_characters(code: &str, key: Option<&str>, virtual_key: u16) -> (u16, u16) {
    // The pinned CEF synthesizes an NSEventFlagsChanged event when both fields are zero.
    if matches!(
        code,
        "ShiftLeft"
            | "ShiftRight"
            | "ControlLeft"
            | "ControlRight"
            | "AltLeft"
            | "AltRight"
            | "MetaLeft"
            | "MetaRight"
            | "CapsLock"
            | "Fn"
    ) {
        return (0, 0);
    }
    // Apple function keys are represented by private-use characters in NSEvent.
    let named_key = if code == "NumpadEnter" {
        code
    } else {
        key.unwrap_or(code)
    };
    let named = match named_key {
        "Backspace" => 0x7f,
        "Tab" => 0x09,
        "Enter" => 0x0d,
        "NumpadEnter" => 0x03,
        "Escape" => 0x1b,
        "Space" => 0x20,
        "ArrowUp" => 0xf700,
        "ArrowDown" => 0xf701,
        "ArrowLeft" => 0xf702,
        "ArrowRight" => 0xf703,
        "Insert" => 0xf727,
        "Delete" => 0xf728,
        "Home" => 0xf729,
        "End" => 0xf72b,
        "PageUp" => 0xf72c,
        "PageDown" => 0xf72d,
        _ => code
            .strip_prefix('F')
            .and_then(|number| number.parse::<u16>().ok())
            .filter(|number| (1..=35).contains(number))
            .map_or(0, |number| 0xf703 + number),
    };
    let character = key.and_then(|key| {
        let mut chars = key.chars();
        let value = chars.next()?;
        chars
            .next()
            .is_none()
            .then(|| u16::try_from(u32::from(value)).ok())
            .flatten()
    });
    let fallback = if named != 0 {
        named
    } else {
        match virtual_key {
            65..=90 => virtual_key + 32,
            48..=57 => virtual_key,
            _ => u16::from(b'?'),
        }
    };
    if key == Some("Dead") {
        (0, fallback)
    } else {
        let value = character.unwrap_or(fallback);
        (value, value)
    }
}
