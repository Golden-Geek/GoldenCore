use std::{
    cell::Cell,
    sync::{Arc, atomic::Ordering},
};

use windows::{
    Win32::{
        Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::{
            BeginPaint, COLOR_WINDOW, CreateSolidBrush, DEFAULT_GUI_FONT, DeleteObject, EndPaint, FillRect,
            GetStockObject, HBRUSH, InvalidateRect, PAINTSTRUCT,
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::{ICC_BAR_CLASSES, INITCOMMONCONTROLSEX, InitCommonControlsEx, TBM_SETPOS, TBM_SETRANGEMAX},
            WindowsAndMessaging::*,
        },
    },
    core::{PCWSTR, w},
};

use super::{AMBER, Model, OCEAN, ROSE};

const CLASS: PCWSTR = w!("GoldenColorSurfaceEditor");
const TBM_GETPOS: u32 = WM_USER;
const PRESETS: [[u8; 3]; 3] = [OCEAN, AMBER, ROSE];
const SWATCH: RECT = RECT {
    left: 18,
    top: 41,
    right: 409,
    bottom: 106,
};

struct WindowState {
    model: Arc<Model>,
    sliders: Cell<[HWND; 3]>,
    value: Cell<HWND>,
}

pub struct Editor {
    window: HWND,
    state: Box<WindowState>,
    visible_stream: bool,
}

impl Editor {
    pub fn new(model: Arc<Model>) -> windows::core::Result<Self> {
        let state = Box::new(WindowState {
            model,
            sliders: Cell::default(),
            value: Cell::default(),
        });
        // SAFETY: window creation, child control creation and dispatch are all on this UI thread.
        // The boxed state remains pinned until the parent and all of its children are destroyed.
        unsafe {
            let common = INITCOMMONCONTROLSEX {
                dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
                dwICC: ICC_BAR_CLASSES,
            };
            InitCommonControlsEx(&common).ok()?;
            let instance: HINSTANCE = GetModuleHandleW(None)?.into();
            if RegisterClassW(&WNDCLASSW {
                hInstance: instance,
                lpszClassName: CLASS,
                lpfnWndProc: Some(dispatch),
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                hbrBackground: HBRUSH((COLOR_WINDOW.0 as usize + 1) as _),
                ..Default::default()
            }) == 0
            {
                return Err(windows::core::Error::from_win32());
            }
            let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
            let mut size = RECT {
                left: 0,
                top: 0,
                right: 428,
                bottom: 326,
            };
            AdjustWindowRect(&mut size, style, false)?;
            let window = CreateWindowExW(
                WS_EX_CONTROLPARENT,
                CLASS,
                w!("Color Surface"),
                style,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                size.right - size.left,
                size.bottom - size.top,
                None,
                None,
                Some(instance),
                Some((&*state as *const WindowState).cast()),
            )?;
            let editor = Self {
                window,
                state,
                visible_stream: false,
            };
            editor.controls(instance)?;
            Ok(editor)
        }
    }

    unsafe fn controls(&self, instance: HINSTANCE) -> windows::core::Result<()> {
        let create = |class, title, id, rect: [i32; 4], interactive| unsafe {
            let [x, y, width, height] = rect;
            let window = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                title,
                WS_CHILD | WS_VISIBLE | if interactive { WS_TABSTOP } else { WINDOW_STYLE(0) },
                x,
                y,
                width,
                height,
                Some(self.window),
                Some(HMENU(id as usize as _)),
                Some(instance),
                None,
            )?;
            SendMessageW(
                window,
                WM_SETFONT,
                Some(WPARAM(GetStockObject(DEFAULT_GUI_FONT).0 as usize)),
                Some(LPARAM(1)),
            );
            Ok::<_, windows::core::Error>(window)
        };
        create(w!("STATIC"), w!("Frame color"), 0, [18, 19, 110, 22], false)?;
        self.state
            .value
            .set(create(w!("STATIC"), w!(""), 0, [220, 19, 190, 22], false)?);
        let mut sliders = [HWND::default(); 3];
        for (index, label) in [w!("Red"), w!("Green"), w!("Blue")].into_iter().enumerate() {
            let y = 124 + index as i32 * 46;
            create(w!("STATIC"), label, 0, [18, y + 7, 63, 24], false)?;
            let slider = create(
                w!("msctls_trackbar32"),
                w!(""),
                100 + index as i32,
                [84, y, 326, 38],
                true,
            )?;
            unsafe {
                SendMessageW(slider, TBM_SETRANGEMAX, Some(WPARAM(1)), Some(LPARAM(255)));
            }
            sliders[index] = slider;
        }
        self.state.sliders.set(sliders);
        for (index, name) in [w!("Ocean"), w!("Amber"), w!("Rose")].into_iter().enumerate() {
            create(
                w!("BUTTON"),
                name,
                200 + index as i32,
                [18 + index as i32 * 132, 273, 126, 34],
                true,
            )?;
        }
        set_preset(self.window, &self.state, OCEAN);
        Ok(())
    }

    pub fn update(&mut self) {
        let streaming = self.state.model.streaming.load(Ordering::Acquire);
        // SAFETY: this is the owner thread, and the window remains valid for the editor lifetime.
        unsafe {
            if streaming != self.visible_stream {
                let _ = ShowWindow(self.window, if streaming { SW_SHOWNOACTIVATE } else { SW_HIDE });
                self.visible_stream = streaming;
            }
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                if !IsDialogMessageW(self.window, &message).as_bool() {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
        }
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        // SAFETY: the editor is destroyed on its owner thread while state is still live.
        let _ = unsafe { DestroyWindow(self.window) };
    }
}

unsafe extern "system" fn dispatch(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if message == WM_NCCREATE {
        // SAFETY: Win32 supplies a CREATESTRUCTW and the constructor supplied its state pointer.
        let create = unsafe { &*(lparam.0 as *const CREATESTRUCTW) };
        unsafe { SetWindowLongPtrW(window, GWLP_USERDATA, create.lpCreateParams as isize) };
    }
    // SAFETY: only this thread dispatches the window, and its state is retained through destruction.
    let state = unsafe { (GetWindowLongPtrW(window, GWLP_USERDATA) as *const WindowState).as_ref() };
    if let Some(state) = state {
        match message {
            WM_COMMAND if (200..203).contains(&(wparam.0 & 0xffff)) && (wparam.0 >> 16) == 0 => {
                set_preset(window, state, PRESETS[(wparam.0 & 0xffff) - 200]);
                return LRESULT(0);
            }
            WM_HSCROLL if lparam.0 != 0 && state.sliders.get().iter().any(|control| control.0 as isize == lparam.0) => {
                let color = state.sliders.get().map(|control| {
                    // SAFETY: these child sliders belong to this window and return a bounded position.
                    unsafe { SendMessageW(control, TBM_GETPOS, None, None) }.0.clamp(0, 255) as u8
                });
                change_color(window, state, color);
                return LRESULT(0);
            }
            WM_CLOSE => {
                // SAFETY: hiding keeps the last edited color available to the active stream.
                let _ = unsafe { ShowWindow(window, SW_HIDE) };
                return LRESULT(0);
            }
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                let color = u32::from_le_bytes({
                    let [r, g, b] = state.model.color();
                    [r, g, b, 0]
                });
                // SAFETY: the GDI objects belong to this paint cycle on the window thread.
                unsafe {
                    let dc = BeginPaint(window, &mut paint);
                    let brush = CreateSolidBrush(COLORREF(color));
                    FillRect(dc, &SWATCH, brush);
                    let _ = DeleteObject(brush.into());
                    let _ = EndPaint(window, &paint);
                }
                return LRESULT(0);
            }
            _ => {}
        }
    }
    // SAFETY: default dispatch for this live native window and its delivered message.
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

fn set_preset(window: HWND, state: &WindowState, color: [u8; 3]) {
    for (slider, value) in state.sliders.get().iter().zip(color) {
        // SAFETY: these sliders are live children, and the preset values lie within their ranges.
        unsafe {
            SendMessageW(*slider, TBM_SETPOS, Some(WPARAM(1)), Some(LPARAM(isize::from(value))));
        }
    }
    change_color(window, state, color);
}

fn change_color(window: HWND, state: &WindowState, [red, green, blue]: [u8; 3]) {
    state.model.set_color([red, green, blue]);
    let value: Vec<_> = format!("#{red:02X}{green:02X}{blue:02X}   RGB {red}, {green}, {blue}")
        .encode_utf16()
        .chain([0])
        .collect();
    // SAFETY: the value is terminated and Win32 copies it during the call.
    unsafe {
        let _ = SetWindowTextW(state.value.get(), PCWSTR(value.as_ptr()));
        let _ = InvalidateRect(Some(window), Some(&SWATCH), false);
    }
}
