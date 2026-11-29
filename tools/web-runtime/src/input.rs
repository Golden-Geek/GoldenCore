use cef::{sys::cef_event_flags_t as Flags, *};
use golden_video::Extent2D;
use golden_video::web::{Button, Input, Modifiers};

mod keyboard;
mod keyboard_codes;
use keyboard::Keyboard;

#[derive(Default)]
pub struct State {
    buttons: u32,
    keys: Keyboard,
}

impl State {
    pub fn dispatch(&mut self, host: &BrowserHost, extent: Extent2D, input: Input) {
        match input {
            Input::Move {
                position,
                modifiers,
                leaving,
            } => {
                let event = self.pointer(extent, position, modifiers);
                host.send_mouse_move_event(Some(&event), i32::from(leaving));
            }
            Input::Button {
                position,
                modifiers,
                button,
                down,
                count,
            } => {
                let (button, flag) = mouse_button(button);
                if down {
                    self.buttons |= flag;
                    host.set_focus(1);
                } else {
                    self.buttons &= !flag;
                }
                let event = self.pointer(extent, position, modifiers);
                host.send_mouse_click_event(Some(&event), button, i32::from(!down), count.clamp(1, 2).into());
            }
            Input::Wheel {
                position,
                modifiers,
                delta,
            } => {
                let event = self.pointer(extent, position, modifiers);
                host.send_mouse_wheel_event(Some(&event), delta[0].saturating_neg(), delta[1].saturating_neg());
            }
            Input::Focus { focused } => {
                if !focused {
                    self.buttons = 0;
                    host.send_capture_lost_event();
                    for event in self.keys.release_all() {
                        host.send_key_event(Some(&event));
                    }
                }
                host.set_focus(i32::from(focused));
            }
            Input::Key {
                windows_code,
                code,
                key,
                modifiers,
                down,
                repeat,
            } => {
                if let Some(event) =
                    self.keys
                        .transition(windows_code, code.as_deref(), key.as_deref(), modifiers, down, repeat)
                {
                    host.send_key_event(Some(&event));
                }
            }
            Input::Text { text } => {
                // The CEF C API requires a range pointer even when no explicit
                // replacement range is selected.
                let selection = Range {
                    from: u32::MAX,
                    to: u32::MAX,
                };
                host.ime_commit_text(Some(&CefString::from(text.as_str())), Some(&selection), 0);
            }
        }
    }

    fn pointer(&self, extent: Extent2D, position: [f64; 2], modifiers: Modifiers) -> MouseEvent {
        MouseEvent {
            x: pixel(position[0], extent.width()),
            y: pixel(position[1], extent.height()),
            modifiers: self.buttons | modifier_flags(modifiers),
        }
    }
}

fn pixel(value: f64, size: u32) -> i32 {
    let position = (value.clamp(0.0, 1.0) * f64::from(size)).floor() as u32;
    position.min(size - 1) as i32
}

fn mouse_button(button: Button) -> (MouseButtonType, u32) {
    let (kind, flag) = match button {
        Button::Left => (MouseButtonType::LEFT, Flags::EVENTFLAG_LEFT_MOUSE_BUTTON),
        Button::Middle => (MouseButtonType::MIDDLE, Flags::EVENTFLAG_MIDDLE_MOUSE_BUTTON),
        Button::Right => (MouseButtonType::RIGHT, Flags::EVENTFLAG_RIGHT_MOUSE_BUTTON),
    };
    (kind, flag.0 as u32)
}

fn modifier_flags(modifiers: Modifiers) -> u32 {
    let bits = [
        (modifiers.shift, Flags::EVENTFLAG_SHIFT_DOWN),
        (modifiers.control, Flags::EVENTFLAG_CONTROL_DOWN),
        (modifiers.alt, Flags::EVENTFLAG_ALT_DOWN),
        (modifiers.meta, Flags::EVENTFLAG_COMMAND_DOWN),
    ];
    bits.into_iter()
        .filter(|&(set, _)| set)
        .fold(0, |mask, (_, flag)| mask | flag.0 as u32)
}

#[cfg(test)]
#[path = "../tests/unit/input.rs"]
mod tests;
