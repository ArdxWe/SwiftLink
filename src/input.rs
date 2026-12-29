use serde::Deserialize;
use std::collections::BTreeSet;

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Event {
    Move { x: f64, y: f64 },
    Button { button: u8, down: bool },
    Key { code: String, down: bool },
    Scroll { delta: i32 },
    Reset,
}
#[derive(Default)]
pub struct Controls {
    keys: BTreeSet<u16>,
    buttons: BTreeSet<u8>,
}
impl Controls {
    pub fn reset(&mut self) {
        for b in std::mem::take(&mut self.buttons) {
            platform::button(b, false)
        }
        for k in std::mem::take(&mut self.keys) {
            platform::key(k, false)
        }
    }
    pub fn apply(&mut self, e: Event) {
        match e {
            Event::Move { x, y } if (0.0..=1.).contains(&x) && (0.0..=1.).contains(&y) => {
                platform::position(x, y, self.buttons.first().copied())
            }
            Event::Button { button: b, down } if b <= 2 => {
                let changed = if down {
                    self.buttons.insert(b)
                } else {
                    self.buttons.remove(&b)
                };
                if changed {
                    platform::button(b, down)
                }
            }
            Event::Key { code, down } => {
                if let Some(k) = keycode(&code) {
                    let changed = if down {
                        self.keys.insert(k)
                    } else {
                        self.keys.remove(&k)
                    };
                    if changed {
                        platform::key(k, down)
                    }
                }
            }
            Event::Scroll { delta } => platform::scroll(delta.clamp(-10, 10)),
            Event::Reset => self.reset(),
            _ => {}
        }
    }
}
// DOM physical key, macOS virtual key, Windows virtual key.
fn keycode(code: &str) -> Option<u16> {
    let pair = match code {
        "Enter" => (36, 13),
        "Space" => (49, 32),
        "Tab" => (48, 9),
        "Backspace" => (51, 8),
        "Delete" => (117, 46),
        "Escape" => (53, 27),
        "ArrowLeft" => (123, 37),
        "ArrowRight" => (124, 39),
        "ArrowUp" => (126, 38),
        "ArrowDown" => (125, 40),
        "ShiftLeft" => (56, 160),
        "ShiftRight" => (60, 161),
        "ControlLeft" => (59, 162),
        "ControlRight" => (62, 163),
        "AltLeft" => (58, 164),
        "AltRight" => (61, 165),
        "MetaLeft" => (55, 91),
        "MetaRight" => (54, 92),
        "Minus" => (27, 189),
        "Equal" => (24, 187),
        "Comma" => (43, 188),
        "Period" => (47, 190),
        "Slash" => (44, 191),
        "Semicolon" => (41, 186),
        "Quote" => (39, 222),
        "BracketLeft" => (33, 219),
        "BracketRight" => (30, 221),
        "Backslash" => (42, 220),
        "Backquote" => (50, 192),
        _ => match code.as_bytes() {
            [b'K', b'e', b'y', c @ b'A'..=b'Z'] => (
                [
                    0, 11, 8, 2, 14, 3, 5, 4, 34, 38, 40, 37, 46, 45, 31, 35, 12, 15, 1, 17, 32, 9,
                    13, 7, 16, 6,
                ][(c - b'A') as usize],
                *c as u16,
            ),
            [b'D', b'i', b'g', b'i', b't', c @ b'0'..=b'9'] => (
                [29, 18, 19, 20, 21, 23, 22, 26, 28, 25][(c - b'0') as usize],
                *c as u16,
            ),
            _ => return None,
        },
    };
    Some(if cfg!(windows) { pair.1 } else { pair.0 })
}
#[cfg(target_os = "macos")]
mod platform {
    use std::ffi::c_void;
    type Ptr = *mut c_void;
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Point {
        x: f64,
        y: f64,
    }
    #[repr(C)]
    struct Rect {
        origin: Point,
        size: Point,
    }
    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        fn AXIsProcessTrusted() -> bool;
        fn CGMainDisplayID() -> u32;
        fn CGDisplayBounds(id: u32) -> Rect;
        fn CGEventCreate(src: Ptr) -> Ptr;
        fn CGEventGetLocation(e: Ptr) -> Point;
        fn CGEventCreateKeyboardEvent(src: Ptr, key: u16, down: bool) -> Ptr;
        fn CGEventCreateMouseEvent(src: Ptr, t: u32, p: Point, b: u32) -> Ptr;
        fn CGEventCreateScrollWheelEvent(src: Ptr, units: u32, count: u32, delta: i32, ...) -> Ptr;
        fn CGEventPost(tap: u32, e: Ptr);
        fn CFRelease(e: Ptr);
    }
    const NIL: Ptr = std::ptr::null_mut();
    pub fn ready() -> bool {
        unsafe { AXIsProcessTrusted() }
    }
    fn post(e: Ptr) {
        if !e.is_null() {
            unsafe {
                CGEventPost(0, e);
                CFRelease(e)
            }
        }
    }
    pub fn key(k: u16, d: bool) {
        unsafe { post(CGEventCreateKeyboardEvent(NIL, k, d)) }
    }
    pub fn position(x: f64, y: f64, b: Option<u8>) {
        unsafe {
            let s = CGDisplayBounds(CGMainDisplayID()).size;
            let p = Point {
                x: x * (s.x - 1.),
                y: y * (s.y - 1.),
            };
            let (t, i) = match b {
                Some(0) => (6, 0),
                Some(2) => (7, 1),
                Some(1) => (27, 2),
                _ => (5, 0),
            };
            post(CGEventCreateMouseEvent(NIL, t, p, i))
        }
    }
    pub fn button(b: u8, d: bool) {
        unsafe {
            let e = CGEventCreate(NIL);
            if e.is_null() {
                return;
            }
            let p = CGEventGetLocation(e);
            CFRelease(e);
            let i = [0, 2, 1][b as usize];
            post(CGEventCreateMouseEvent(
                NIL,
                [1, 3, 25][i as usize] + u32::from(!d),
                p,
                i,
            ))
        }
    }
    pub fn scroll(d: i32) {
        unsafe { post(CGEventCreateScrollWheelEvent(NIL, 1, 1, d)) }
    }
}
#[cfg(windows)]
mod platform {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
    pub fn ready() -> bool {
        true
    }
    pub fn key(k: u16, d: bool) {
        unsafe { keybd_event(k as u8, 0, if d { 0 } else { KEYEVENTF_KEYUP }, 0) }
    }
    pub fn position(x: f64, y: f64, _: Option<u8>) {
        unsafe {
            mouse_event(
                MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE,
                (x * 65535.) as i32,
                (y * 65535.) as i32,
                0,
                0,
            )
        }
    }
    pub fn button(b: u8, d: bool) {
        let flags = [
            [MOUSEEVENTF_LEFTUP, MOUSEEVENTF_LEFTDOWN],
            [MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MIDDLEDOWN],
            [MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_RIGHTDOWN],
        ];
        unsafe { mouse_event(flags[b as usize][d as usize], 0, 0, 0, 0) }
    }
    pub fn scroll(d: i32) {
        unsafe { mouse_event(MOUSEEVENTF_WHEEL, 0, 0, d * 120, 0) }
    }
}
#[cfg(not(any(windows, target_os = "macos")))]
mod platform {
    pub fn ready() -> bool {
        false
    }
    pub fn key(_: u16, _: bool) {}
    pub fn button(_: u8, _: bool) {}
    pub fn position(_: f64, _: f64, _: Option<u8>) {}
    pub fn scroll(_: i32) {}
}
pub use platform::ready;
