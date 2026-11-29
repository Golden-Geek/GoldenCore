use std::{
    cell::{Cell, RefCell},
    rc::Rc as LocalRc,
};

use cef::{rc::Rc, *};
use golden_video::web::{
    Control, ControlValue, DocumentControls, Event, TEXTURE_INPUT_ENCODED_BYTES, TEXTURE_INPUT_HEIGHT,
    TEXTURE_INPUT_WIDTH,
};
use uuid::Uuid;

use crate::pipe::Events;

const REQUEST: &str = "GoldenWeb.Controls.Request";
const DECLARE: &str = "GoldenWeb.Controls.Declare";
const SET: &str = "GoldenWeb.Controls.Set";
const TEXTURE: &str = "GoldenWeb.Texture.Set";
const NATIVE: &str = "__goldenWebControlBridge";
const DELIVER: &str = "__goldenWebDeliverControl";
const DELIVER_TEXTURE: &str = "__goldenWebDeliverTexture";
const INSTALL_API: &str = "((native, width, height) => {
    const stringify = JSON.stringify;
    const parse = JSON.parse;
    const decode = globalThis.atob.bind(globalThis);
    const Pixels = globalThis.Uint8ClampedArray;
    const Image = globalThis.ImageData;
    let receive;
    let textureReceiver;
    let frame = null;
    Object.defineProperties(globalThis, {
        __goldenWebControlBridge: { value: native },
        __goldenWebDeliverControl: { value: (id, json) => receive?.(id, parse(json)) },
        __goldenWebDeliverTexture: { value: encoded => {
            if (!encoded) {
                frame = null;
            } else {
                const bgra = decode(encoded);
                const rgba = new Pixels(bgra.length);
                for (let i = 0; i < bgra.length; i += 4) {
                    rgba[i] = bgra.charCodeAt(i + 2);
                    rgba[i + 1] = bgra.charCodeAt(i + 1);
                    rgba[i + 2] = bgra.charCodeAt(i);
                    rgba[i + 3] = bgra.charCodeAt(i + 3);
                }
                frame = new Image(rgba, width, height);
            }
            textureReceiver?.(frame);
        } },
        goldenWebTexture: { value: Object.freeze({ subscribe(onFrame) {
            if (typeof onFrame !== 'function') throw new TypeError('Pass an onFrame callback');
            textureReceiver = onFrame;
            onFrame(frame);
            return () => { if (textureReceiver === onFrame) textureReceiver = undefined; };
        } }) },
        goldenWebControls: { value: Object.freeze({ register(controls, onChange) {
            if (typeof onChange !== 'function') throw new TypeError('Pass an onChange callback');
            native('register', stringify(controls));
            receive = onChange;
        } }) }
    });
})";

thread_local! {
    // Only the CEF message receiver may bind a browser-issued document token or admit a value.
    // Clear this before calling page JavaScript, which can call register but cannot send host messages.
    static HOST_COMMAND: Cell<bool> = const { Cell::new(false) };
}

#[derive(Default)]
pub struct BrowserControls(Option<CurrentDocument>);

struct CurrentDocument {
    document: Uuid,
    frame: String,
    url: String,
    declarations: Option<Vec<Control>>,
}

impl BrowserControls {
    pub fn clear(&mut self, events: &Events, page: Uuid) {
        if self.0.take().is_some() {
            events.report(Event::Controls { page, controls: None });
        }
    }

    pub fn request(&mut self, frame: &Frame) {
        let url = CefString::from(&frame.url()).to_string();
        if !url::Url::parse(&url).is_ok_and(|url| matches!(url.scheme(), "http" | "https")) || url.len() > 8192 {
            return;
        }
        let document = Uuid::new_v4();
        self.0 = Some(CurrentDocument {
            document,
            frame: identifier(frame),
            url,
            declarations: None,
        });
        send(frame, ProcessId::RENDERER, REQUEST, &[&document.to_string()]);
    }

    pub fn declaration(&mut self, frame: &Frame, message: &ProcessMessage) -> Option<DocumentControls> {
        let current = self.0.as_mut()?;
        let args = message.argument_list()?;
        if frame.is_main() != 1
            || identifier(frame) != current.frame
            || args.size() != 2
            || Uuid::parse_str(&string(&args, 0)).ok()? != current.document
            || current
                .declarations
                .as_ref()
                .is_some_and(|controls| !controls.is_empty())
        {
            return None;
        }
        let declarations = Control::parse(&string(&args, 1)).ok()?;
        if current.declarations.as_ref() == Some(&declarations) {
            return None;
        }
        current.declarations = Some(declarations.clone());
        Some(DocumentControls {
            document: current.document,
            url: current.url.clone(),
            declarations,
        })
    }

    pub fn set(&self, browser: &Browser, document: Uuid, id: &str, value: &ControlValue) {
        let Some(current) = self.0.as_ref().filter(|current| current.document == document) else {
            return;
        };
        if !current
            .declarations
            .iter()
            .flatten()
            .any(|control| control.id == id && control.kind.accepts(value))
        {
            return;
        }
        let Some(frame) = browser.main_frame().filter(|frame| identifier(frame) == current.frame) else {
            return;
        };
        if let Ok(value) = serde_json::to_string(value) {
            send(&frame, ProcessId::RENDERER, SET, &[&document.to_string(), id, &value]);
        }
    }

    pub fn texture(&self, browser: &Browser, document: Uuid, bgra: Option<&str>) {
        let Some(current) = self.0.as_ref().filter(|current| current.document == document) else {
            return;
        };
        if bgra.is_some_and(|pixels| pixels.len() != TEXTURE_INPUT_ENCODED_BYTES) {
            return;
        }
        let Some(frame) = browser.main_frame().filter(|frame| identifier(frame) == current.frame) else {
            return;
        };
        send(
            &frame,
            ProcessId::RENDERER,
            TEXTURE,
            &[&document.to_string(), bgra.unwrap_or_default()],
        );
    }
}

pub fn declaration_message(message: &ProcessMessage) -> bool {
    CefString::from(&message.name()).to_string() == DECLARE
}

fn send(frame: &Frame, target: ProcessId, name: &str, values: &[&str]) {
    let Some(mut message) = process_message_create(Some(&CefString::from(name))) else {
        return;
    };
    let Some(list) = message.argument_list() else { return };
    if list.set_size(values.len()) != 1 {
        return;
    }
    for (index, value) in values.iter().enumerate() {
        if list.set_string(index, Some(&CefString::from(*value))) != 1 {
            return;
        }
    }
    drop(list);
    frame.send_process_message(target, Some(&mut message));
}

fn identifier(frame: &Frame) -> String {
    CefString::from(&frame.identifier()).to_string()
}

fn string(list: &ListValue, index: usize) -> String {
    CefString::from(&list.string(index)).to_string()
}

#[derive(Default)]
struct Registration {
    document: Option<Uuid>,
    controls: Option<Vec<Control>>,
}

impl Registration {
    fn announce(&self, frame: &Frame) {
        if let Some(document) = self.document
            && let Ok(json) = serde_json::to_string(self.controls.as_deref().unwrap_or_default())
        {
            send(frame, ProcessId::BROWSER, DECLARE, &[&document.to_string(), &json]);
        }
    }
}

wrap_render_process_handler! {
    struct ControlsRenderer;

    impl RenderProcessHandler {
        fn on_context_created(&self, _browser: Option<&mut Browser>, frame: Option<&mut Frame>, context: Option<&mut V8Context>) {
            let (Some(frame), Some(context)) = (frame, context) else { return };
            if frame.is_main() != 1 {
                return;
            }
            let mut install = None;
            let mut exception = None;
            if context.eval(Some(&CefString::from(INSTALL_API)), None, 1, Some(&mut install), Some(&mut exception)) == 0 {
                return;
            }
            let mut handler = Bridge::new(LocalRc::new(RefCell::new(Registration::default())));
            if let Some(install) = install {
                let native = v8_value_create_function(Some(&CefString::from(NATIVE)), Some(&mut handler));
                install.execute_function_with_context(Some(context), None, Some(&[
                    native, v8_value_create_uint(TEXTURE_INPUT_WIDTH), v8_value_create_uint(TEXTURE_INPUT_HEIGHT),
                ]));
            }
        }

        fn on_process_message_received(&self, _browser: Option<&mut Browser>, frame: Option<&mut Frame>, source: ProcessId, message: Option<&mut ProcessMessage>) -> i32 {
            let (Some(frame), Some(message)) = (frame, message) else { return 0 };
            let name = CefString::from(&message.name()).to_string();
            if source != ProcessId::BROWSER || frame.is_main() != 1 || !matches!(name.as_str(), REQUEST | SET | TEXTURE) {
                return 0;
            }
            let expected = match name.as_str() { SET => 3, TEXTURE => 2, _ => 1 };
            let Some(args) = message.argument_list().filter(|args| args.size() == expected) else { return 1 };
            if let Some(context) = frame.v8_context().filter(|context| context.enter() == 1) {
                deliver(&context, &name, &args);
                context.exit();
            }
            1
        }
    }
}

pub fn renderer() -> RenderProcessHandler {
    ControlsRenderer::new()
}

fn deliver(context: &V8Context, name: &str, args: &ListValue) {
    let Some(global) = context.global() else { return };
    let Some(bridge) = global.value_bykey(Some(&CefString::from(NATIVE))).filter(|bridge| {
        bridge.is_function() == 1
            && bridge.function_handler().is_some()
            && CefString::from(&bridge.function_name()).to_string() == NATIVE
    }) else {
        return;
    };
    let mut values = Vec::with_capacity(4);
    values.push(v8_value_create_string(Some(&CefString::from(name))));
    for index in 0..args.size() {
        values.push(v8_value_create_string(Some(&CefString::from(&args.string(index)))));
    }
    let previous = HOST_COMMAND.replace(true);
    let accepted = bridge
        .execute_function(None, Some(&values))
        .is_some_and(|value| value.bool_value() == 1);
    HOST_COMMAND.set(previous);
    let callback = match name {
        SET if accepted => DELIVER,
        TEXTURE if accepted => DELIVER_TEXTURE,
        _ => return,
    };
    if let Some(callback) = global.value_bykey(Some(&CefString::from(callback))) {
        callback.execute_function(None, Some(&values[2..]));
    }
}

wrap_v8_handler! {
    struct Bridge {
        registration: LocalRc<RefCell<Registration>>,
    }

    impl V8Handler {
        fn execute(&self, _name: Option<&CefString>, _object: Option<&mut V8Value>, args: Option<&[Option<V8Value>]>, result: Option<&mut Option<V8Value>>, exception: Option<&mut CefString>) -> i32 {
            let accepted = self.handle(args.unwrap_or_default());
            match accepted {
                Ok(accept) => {
                    if let Some(result) = result { *result = v8_value_create_bool(i32::from(accept)); }
                }
                Err(error) => {
                    if let Some(exception) = exception { *exception = CefString::from(error); }
                }
            }
            1
        }
    }
}

impl Bridge {
    fn handle(&self, args: &[Option<V8Value>]) -> Result<bool, &'static str> {
        let host_command = HOST_COMMAND.replace(false);
        let read = |index: usize| -> Option<String> {
            let value = args.get(index)?.as_ref().filter(|value| value.is_string() == 1)?;
            Some(CefString::from(&value.string_value()).to_string())
        };
        let frame = v8_context_get_current_context()
            .and_then(|context| context.frame())
            .filter(|frame| frame.is_main() == 1)
            .ok_or("Page controls require the main document")?;
        let mut registration = self.registration.borrow_mut();
        match read(0).as_deref() {
            Some("register") if args.len() == 2 => {
                if registration.controls.is_some() {
                    return Err("Page controls may be registered once per document");
                }
                registration.controls = Some(Control::parse(&read(1).ok_or("Invalid page control declaration")?)?);
                registration.announce(&frame);
                Ok(true)
            }
            Some(REQUEST) if host_command && args.len() == 2 => {
                registration.document = read(1).and_then(|document| Uuid::parse_str(&document).ok());
                registration.announce(&frame);
                Ok(true)
            }
            Some(SET) if host_command && args.len() == 4 => {
                let document = read(1).and_then(|document| Uuid::parse_str(&document).ok());
                let id = read(2).unwrap_or_default();
                let value = read(3).and_then(|value| serde_json::from_str::<ControlValue>(&value).ok());
                Ok(document.is_some()
                    && registration.document == document
                    && value.is_some_and(|value| {
                        registration
                            .controls
                            .iter()
                            .flatten()
                            .any(|control| control.id == id && control.kind.accepts(&value))
                    }))
            }
            Some(TEXTURE) if host_command && args.len() == 3 => {
                let document = read(1).and_then(|document| Uuid::parse_str(&document).ok());
                Ok(document.is_some() && registration.document == document)
            }
            _ => Ok(false),
        }
    }
}
