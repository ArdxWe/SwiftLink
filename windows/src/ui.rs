// Window ownership stays on the message thread. Workers exchange only plain data.
#![allow(unsafe_op_in_unsafe_fn)]
use crate::{Action, Event, pair::Cloud, render::Renderer, session, video::Frame};
use serde_json::json;
use std::{
    cell::RefCell,
    ptr::{null, null_mut},
    sync::Arc,
};
use tokio::sync::{mpsc, watch};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::{LibraryLoader::GetModuleHandleW, RemoteDesktop::*},
    UI::{Controls::*, HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};
const FRAME_READY: u32 = WM_APP + 1;
const BLUE: u32 = 0xe95428;
const INK: u32 = 0x382418;
const MUTED: u32 = 0x866e5b;
const RED: u32 = 0x4740ca;
const BG: u32 = 0xfbf7f3;
const WHITE: u32 = 0xffffff;
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
#[derive(Clone, Copy, PartialEq)]
enum Page {
    Home,
    Wait,
    Code,
    Verify(bool),
    Share,
    View,
}
struct Link {
    events: mpsc::UnboundedReceiver<Event>,
    actions: mpsc::Sender<Action>,
    stop: watch::Sender<bool>,
    frames: watch::Receiver<Option<Arc<Frame>>>,
}
struct App {
    hwnd: HWND,
    edit: HWND,
    video: HWND,
    buttons: [HWND; 5],
    font: HFONT,
    rt: tokio::runtime::Runtime,
    link: Option<Link>,
    page: Page,
    note: String,
    code: String,
    codec: String,
    route: &'static str,
    control: bool,
    focused: bool,
    seq: u64,
    area: RECT,
    renderer: Option<Renderer>,
    software: bool,
    last: Option<Arc<Frame>>,
}
thread_local! {static APP:RefCell<Option<App>>=const{RefCell::new(None)};}
unsafe fn rect(hwnd: HWND) -> RECT {
    let mut r = RECT::default();
    GetClientRect(hwnd, &mut r);
    r
}
unsafe fn font(size: i32, bold: bool) -> HFONT {
    CreateFontW(
        -size,
        0,
        0,
        0,
        if bold { 650 } else { 400 },
        0,
        0,
        0,
        1,
        0,
        0,
        5,
        0,
        wide("Microsoft YaHei UI").as_ptr(),
    )
}
unsafe fn fill(dc: HDC, r: RECT, c: u32) {
    let b = CreateSolidBrush(c);
    FillRect(dc, &r, b);
    DeleteObject(b);
}
unsafe fn rounded(dc: HDC, r: RECT, c: u32, radius: i32) {
    let b = CreateSolidBrush(c);
    let old = SelectObject(dc, b);
    let p = SelectObject(dc, GetStockObject(NULL_PEN));
    RoundRect(dc, r.left, r.top, r.right, r.bottom, radius, radius);
    SelectObject(dc, p);
    SelectObject(dc, old);
    DeleteObject(b);
}
unsafe fn text(dc: HDC, mut r: RECT, label: &str, size: i32, color: u32, center: bool, bold: bool) {
    let f = font(size, bold);
    let old = SelectObject(dc, f);
    SetBkMode(dc, TRANSPARENT as _);
    SetTextColor(dc, color);
    DrawTextW(
        dc,
        wide(label).as_ptr(),
        -1,
        &mut r,
        DT_SINGLELINE
            | DT_VCENTER
            | DT_END_ELLIPSIS
            | DT_NOPREFIX
            | if center { DT_CENTER } else { DT_LEFT },
    );
    SelectObject(dc, old);
    DeleteObject(f);
}
unsafe fn child(parent: HWND, class: &str, style: u32, id: usize) -> HWND {
    CreateWindowExW(
        0,
        wide(class).as_ptr(),
        null(),
        WS_CHILD | style,
        0,
        0,
        0,
        0,
        parent,
        id as _,
        GetModuleHandleW(null()),
        null(),
    )
}
unsafe fn place(h: HWND, r: RECT) {
    SetWindowPos(
        h,
        null_mut(),
        r.left,
        r.top,
        r.right - r.left,
        r.bottom - r.top,
        SWP_SHOWWINDOW | SWP_NOACTIVATE | SWP_NOZORDER,
    );
}
fn bounds(x: i32, y: i32, w: i32, h: i32) -> RECT {
    RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}
impl App {
    unsafe fn new(hwnd: HWND) -> Self {
        let edit = child(
            hwnd,
            "EDIT",
            WS_TABSTOP | (ES_CENTER | ES_NUMBER | ES_AUTOHSCROLL) as u32,
            10,
        );
        let f = font(21, true);
        SendMessageW(edit, WM_SETFONT, f as _, 1);
        SendMessageW(edit, EM_SETLIMITTEXT, 6, 0);
        SendMessageW(edit, EM_SETCUEBANNER, 1, wide("6 位连接码").as_ptr() as _);
        let video = child(hwnd, "STATIC", WS_DISABLED, 11);
        let buttons =
            std::array::from_fn(|i| child(hwnd, "BUTTON", WS_TABSTOP | BS_OWNERDRAW as u32, i + 1));
        Self {
            hwnd,
            edit,
            video,
            buttons,
            font: f,
            rt: tokio::runtime::Runtime::new().unwrap(),
            link: None,
            page: Page::Home,
            note: "就绪  ·  优先直连".into(),
            code: String::new(),
            codec: String::new(),
            route: "UDP 直连",
            control: false,
            focused: false,
            seq: 0,
            area: RECT::default(),
            renderer: None,
            software: false,
            last: None,
        }
    }
    unsafe fn repaint(&self) {
        InvalidateRect(self.hwnd, null(), 0);
    }
    unsafe fn button(&self, i: usize, title: &str, r: RECT) {
        let h = self.buttons[i - 1];
        SetWindowTextW(h, wide(title).as_ptr());
        place(h, r);
        InvalidateRect(h, null(), 1);
    }
    unsafe fn layout(&mut self) {
        let r = rect(self.hwnd);
        let (w, h) = (r.right, r.bottom);
        let (x, y) = (w / 2, h / 2);
        for b in self.buttons {
            ShowWindow(b, SW_HIDE);
        }
        if self.page != Page::Home {
            ShowWindow(self.edit, SW_HIDE);
        }
        if self.page != Page::View {
            ShowWindow(self.video, SW_HIDE);
        }
        match self.page {
            Page::Home => {
                self.button(1, "连接帮助", bounds(x + 232, y - 204, 116, 36));
                self.button(2, "＋  生成连接码", bounds(x - 313, y + 72, 274, 43));
                place(self.edit, bounds(x + 41, y + 79, 156, 30));
                self.button(3, "连接  →", bounds(x + 215, y + 72, 98, 43));
            }
            Page::View => {
                self.button(5, "断开", bounds(w - 100, 9, 86, 34));
                self.position_video();
            }
            _ => {
                self.button(
                    5,
                    if self.page == Page::Wait || self.page == Page::Code {
                        "取消"
                    } else {
                        "断开"
                    },
                    bounds(x - 60, y + 143, 120, 38),
                );
                if self.page == Page::Verify(true) {
                    self.button(2, "仅共享画面", bounds(x - 205, y + 63, 177, 44));
                    self.button(3, "共享并允许控制", bounds(x - 12, y + 63, 217, 44));
                } else if self.page == Page::Share {
                    self.button(
                        4,
                        if self.control {
                            "收回控制"
                        } else {
                            "允许控制"
                        },
                        bounds(x - 100, y + 53, 200, 44),
                    );
                }
            }
        }
        self.repaint();
    }
    unsafe fn draw(&self, dc: HDC, r: RECT) {
        let (w, h) = (r.right, r.bottom);
        let (x, y) = (w / 2, h / 2);
        fill(
            dc,
            r,
            if self.page == Page::View {
                0x201910
            } else {
                BG
            },
        );
        if self.page == Page::View {
            text(
                dc,
                bounds(20, 0, w - 135, 51),
                &format!(
                    "{}   ·   {}",
                    self.route,
                    if self.focused {
                        "正在控制   ·   Esc 释放键鼠"
                    } else if self.control {
                        "已授权控制   ·   点击画面操作"
                    } else {
                        "仅观看"
                    }
                ),
                16,
                WHITE,
                false,
                true,
            );
            if self.last.is_none() {
                text(
                    dc,
                    bounds(0, y - 20, w, 40),
                    "正在等待首帧…",
                    18,
                    WHITE,
                    true,
                    false,
                )
            }
            return;
        }
        rounded(dc, bounds(x - 348, y - 201, 32, 32), BLUE, 15);
        text(
            dc,
            bounds(x - 348, y - 202, 32, 32),
            "S",
            21,
            WHITE,
            true,
            true,
        );
        text(
            dc,
            bounds(x - 305, y - 206, 200, 42),
            "SwiftLink",
            25,
            INK,
            false,
            true,
        );
        if self.page == Page::Home {
            text(
                dc,
                bounds(x + 122, y - 202, 105, 32),
                "跨网配对",
                14,
                MUTED,
                true,
                false,
            );
            rounded(dc, bounds(x - 350, y - 145, 700, 296), WHITE, 36);
            fill(dc, bounds(x, y - 109, 1, 220), BG);
            for (cx, accent, shade, symbol, title, caption) in [
                (
                    x - 176,
                    BLUE,
                    0xffede1,
                    "↑",
                    "共享这台电脑",
                    "核对校验码后，由你决定是否共享",
                ),
                (
                    x + 176,
                    0xca4d79,
                    0xffebef,
                    "↖",
                    "控制另一台电脑",
                    "输入对方生成的一次性连接码",
                ),
            ] {
                rounded(dc, bounds(cx - 50, y - 108, 100, 65), INK, 13);
                rounded(dc, bounds(cx - 46, y - 104, 92, 57), shade, 8);
                fill(dc, bounds(cx - 6, y - 43, 12, 9), INK);
                rounded(dc, bounds(cx - 19, y - 35, 38, 4), INK, 4);
                rounded(dc, bounds(cx + 22, y - 72, 40, 40), accent, 40);
                text(
                    dc,
                    bounds(cx + 22, y - 74, 40, 40),
                    symbol,
                    23,
                    WHITE,
                    true,
                    true,
                );
                text(
                    dc,
                    bounds(cx - 169, y - 14, 338, 36),
                    title,
                    22,
                    INK,
                    true,
                    true,
                );
                text(
                    dc,
                    bounds(cx - 169, y + 24, 338, 28),
                    caption,
                    14,
                    MUTED,
                    true,
                    false,
                );
            }
            fill(dc, bounds(x + 42, y + 113, 154, 2), 0xe8ded6);
            text(
                dc,
                bounds(x - 344, y + 164, 690, 34),
                &self.note,
                14,
                MUTED,
                false,
                false,
            );
            return;
        }
        rounded(dc, bounds(x - 350, y - 144, 700, 271), WHITE, 38);
        let (title, main, sub) = match self.page {
            Page::Verify(host) => (
                "请核对两端校验码",
                self.code.as_str(),
                if host {
                    "号码一致后再授权。允许控制会开放本机键鼠。"
                } else {
                    "请让对方核对号码并确认共享。号码不同请断开。"
                },
            ),
            Page::Code => (
                "一次性连接码",
                self.code.as_str(),
                "请在另一台设备输入此码，3 分钟内有效。",
            ),
            Page::Share => (
                "主屏共享中",
                if self.control {
                    "对方可控制键鼠"
                } else {
                    "仅共享画面"
                },
                self.codec.as_str(),
            ),
            _ => ("SwiftLink", "正在建立连接", &self.note[..]),
        };
        text(
            dc,
            bounds(x - 315, y - 120, 630, 34),
            title,
            17,
            MUTED,
            true,
            true,
        );
        text(
            dc,
            bounds(x - 315, y - 85, 630, 69),
            main,
            if main.len() == 6 { 50 } else { 32 },
            if self.page == Page::Share { RED } else { BLUE },
            true,
            true,
        );
        text(
            dc,
            bounds(x - 335, y - 6, 670, 40),
            sub,
            16,
            INK,
            true,
            false,
        );
    }
    unsafe fn paint(&self) {
        let mut ps = PAINTSTRUCT::default();
        let dc = BeginPaint(self.hwnd, &mut ps);
        let r = rect(self.hwnd);
        let mem = CreateCompatibleDC(dc);
        let bmp = CreateCompatibleBitmap(dc, r.right, r.bottom);
        let old = SelectObject(mem, bmp);
        self.draw(mem, r);
        BitBlt(dc, 0, 0, r.right, r.bottom, mem, 0, 0, SRCCOPY);
        SelectObject(mem, old);
        DeleteObject(bmp);
        DeleteDC(mem);
        EndPaint(self.hwnd, &ps);
    }
    unsafe fn stop(&mut self) {
        if let Some(link) = self.link.take() {
            link.stop.send_replace(true);
        }
        self.page = Page::Home;
        self.focused = false;
        self.control = false;
        self.seq = 0;
        self.renderer = None;
        self.software = false;
        self.last = None;
        self.codec.clear();
        self.code.clear();
        self.note = "连接已结束".into();
        ReleaseCapture();
        SetWindowTextW(self.edit, wide("").as_ptr());
        self.layout();
    }
    unsafe fn start(&mut self, join: bool) -> anyhow::Result<()> {
        let code = if join {
            let c = label(self.edit);
            anyhow::ensure!(
                c.len() == 6 && c.bytes().all(|x| x.is_ascii_digit()),
                "请输入 6 位连接码"
            );
            Some(c)
        } else {
            anyhow::ensure!(
                GetSystemMetrics(SM_CMONITORS) == 1,
                "共享前请只保留一台显示器"
            );
            None
        };
        let cloud = Cloud::new()?;
        let (tx, events) = mpsc::unbounded_channel();
        let (actions, rx) = mpsc::channel(200);
        let (send, frames) = watch::channel(None);
        let (stop, signal) = watch::channel(false);
        // Wake the window immediately on new video. The watch channel keeps only the newest frame.
        let mut ready = frames.clone();
        let window = self.hwnd as usize;
        self.rt.spawn(async move {
            while ready.changed().await.is_ok() {
                unsafe {
                    PostMessageW(window as HWND, FRAME_READY, 0, 0);
                }
            }
        });
        self.link = Some(Link {
            events,
            actions,
            stop,
            frames,
        });
        self.page = Page::Wait;
        self.note = "正在联系配对服务…".into();
        self.layout();
        self.rt.spawn(async move {
            let res = session::run(cloud, code, tx.clone(), rx, send, signal, true).await;
            let _ = tx.send(Event::Done(
                res.err()
                    .map(|e| e.to_string())
                    .unwrap_or_else(|| "连接已结束".into()),
            ));
        });
        Ok(())
    }
    unsafe fn act(&mut self, id: usize) -> anyhow::Result<()> {
        if id == 5 {
            self.stop();
            return Ok(());
        }
        match (self.page, id) {
            (Page::Home, 1) => {
                MessageBoxW(
                    self.hwnd,
                    wide(
                        "请在共享端生成六位连接码，另一端在 3 分钟内输入。两端校验码一致后再授权。",
                    )
                    .as_ptr(),
                    wide("连接帮助").as_ptr(),
                    MB_OK | MB_ICONINFORMATION,
                );
            }
            (Page::Home, 2 | 3) => self.start(id == 3)?,
            (Page::Verify(true), 2 | 3) | (Page::Share, 4) => {
                let allow = if id == 4 { !self.control } else { id == 3 };
                if allow && MessageBoxW(self.hwnd,wide("对方将看到主屏并能操作键盘和鼠标。请确认已核对校验码，且对方值得信任。").as_ptr(),wide("允许远程控制这台电脑？").as_ptr(),MB_YESNO|MB_ICONWARNING|MB_DEFBUTTON2)!=IDYES{return Ok(())}
                if let Some(link) = &self.link {
                    let _ = link.actions.try_send(Action::Allow(allow));
                }
            }
            _ => (),
        }
        Ok(())
    }
    unsafe fn tick(&mut self) {
        while let Some(e) = self.link.as_mut().and_then(|l| l.events.try_recv().ok()) {
            match e {
                Event::Code(code) => {
                    self.code = code;
                    self.page = Page::Code;
                }
                Event::Relay => {
                    self.route = "TURN 中继";
                    self.note = "直连未成功，正在尝试 TURN 中继…".into();
                }
                Event::Connecting => {
                    self.route = "UDP 直连";
                    self.page = Page::Wait;
                    self.note = "正在尝试 UDP 直连…".into();
                }
                Event::Verify(pin, host) => {
                    self.code = pin;
                    self.page = Page::Verify(host);
                    FlashWindow(self.hwnd, 1);
                }
                Event::Sharing(enabled) => {
                    self.page = Page::Share;
                    self.control = enabled;
                }
                Event::Watching(enabled) => {
                    self.page = Page::View;
                    self.control = enabled;
                    self.focused = false;
                }
                Event::Codec(codec) => {
                    self.codec = format!("{}   ·   H.264   ·   {codec}", self.route)
                }
                Event::Done(reason) => {
                    self.stop();
                    self.note = reason;
                }
            }
            self.layout();
        }
        if self.page == Page::View {
            if let Some(l) = &mut self.link {
                if l.frames.has_changed().unwrap_or(false) {
                    let f = l.frames.borrow_and_update().clone();
                    if let Some(frame) = f {
                        let changed = self
                            .last
                            .as_ref()
                            .is_none_or(|a| (a.w, a.h) != (frame.w, frame.h));
                        self.last = Some(frame);
                        if changed {
                            self.position_video();
                            self.repaint();
                        }
                        self.present();
                    }
                }
            }
        }
    }
    unsafe fn position_video(&mut self) {
        if let Some(f) = &self.last {
            let r = rect(self.hwnd);
            if r.right < 1 || r.bottom <= 52 {
                return;
            }
            let scale = (r.right as f64 / f.w as f64).min((r.bottom - 52) as f64 / f.h as f64);
            let (w, h) = ((scale * f.w as f64) as i32, (scale * f.h as f64) as i32);
            self.area = bounds((r.right - w) / 2, (r.bottom + 52 - h) / 2, w, h);
            place(self.video, self.area);
        }
    }
    unsafe fn present(&mut self) {
        let Some(f) = &self.last else { return };
        if IsIconic(self.hwnd) != 0 {
            return;
        }
        if self.renderer.as_ref().is_some_and(|r| r.size != (f.w, f.h)) {
            self.renderer = None
        }
        if !self.software {
            if self.renderer.is_none() {
                self.renderer = Renderer::new(self.video, f).ok();
            }
            if self.renderer.as_ref().is_some_and(|r| r.show(f).is_ok()) {
                return;
            }
            self.renderer = None;
            self.software = true
        }
        let dc = GetDC(self.video);
        let r = rect(self.video);
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as _,
                biWidth: f.w as i32,
                biHeight: -(f.h as i32),
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        StretchDIBits(
            dc,
            0,
            0,
            r.right,
            r.bottom,
            0,
            0,
            f.w as _,
            f.h as _,
            f.pixels.as_ptr().cast(),
            &info,
            DIB_RGB_COLORS,
            SRCCOPY,
        );
        ReleaseDC(self.video, dc);
    }
    unsafe fn input(&mut self, moving: bool, value: serde_json::Value) {
        if let Some(l) = &self.link {
            let msg = Action::Input(moving, value.to_string().into());
            if l.actions.try_send(msg).is_err() && !moving {
                self.stop();
            }
        }
    }
    unsafe fn release(&mut self) {
        if self.focused {
            self.focused = false;
            self.input(false, json!({"kind":"reset"}));
            ReleaseCapture();
            self.repaint();
        }
    }
    unsafe fn mouse(&mut self, msg: u32, w: usize, l: isize) {
        if !self.control || self.last.is_none() {
            return;
        }
        if msg == WM_MOUSEWHEEL {
            if self.focused {
                self.input(
                    false,
                    json!({"kind":"scroll","delta":((w>>16) as i16).signum()}),
                );
            }
            return;
        }
        let r = self.area;
        let (x, y) = ((l as i16) as i32, ((l >> 16) as i16) as i32);
        let down = matches!(msg, WM_LBUTTONDOWN | WM_MBUTTONDOWN | WM_RBUTTONDOWN);
        let inside = x >= r.left && x < r.right && y >= r.top && y < r.bottom;
        if down && inside {
            SetFocus(self.hwnd);
            SetCapture(self.hwnd);
            self.focused = true;
            self.repaint();
        }
        if !self.focused || (!inside && GetCapture() != self.hwnd) {
            return;
        }
        let moving = msg == WM_MOUSEMOVE;
        let button = match msg {
            WM_LBUTTONDOWN | WM_LBUTTONUP => 0,
            WM_MBUTTONDOWN | WM_MBUTTONUP => 1,
            _ => 2,
        };
        if !moving && !down {
            ReleaseCapture();
        }
        self.seq += 1;
        let norm = |z: i32, n: i32| (z as f64 / n.max(1) as f64).clamp(0., 1.);
        self.input(moving,json!({"kind":if moving{"move"}else{"button"},"x":norm(x-r.left,r.right-r.left),"y":norm(y-r.top,r.bottom-r.top),"seq":self.seq,"button":button,"down":down}));
    }
}
unsafe fn label(h: HWND) -> String {
    let mut buf = [0u16; 160];
    let n = GetWindowTextW(h, buf.as_mut_ptr(), 160);
    String::from_utf16_lossy(&buf[..n as usize])
}
fn key(v: usize, flags: isize) -> Option<String> {
    let extended = flags & (1 << 24) != 0;
    let s = match v {
        65..=90 => return Some(format!("Key{}", v as u8 as char)),
        48..=57 => return Some(format!("Digit{}", v as u8 as char)),
        16 => {
            if (flags >> 16) & 255 == 54 {
                "ShiftRight"
            } else {
                "ShiftLeft"
            }
        }
        17 => {
            if extended {
                "ControlRight"
            } else {
                "ControlLeft"
            }
        }
        18 => {
            if extended {
                "AltRight"
            } else {
                "AltLeft"
            }
        }
        8 => "Backspace",
        9 => "Tab",
        13 => "Enter",
        32 => "Space",
        37 => "ArrowLeft",
        38 => "ArrowUp",
        39 => "ArrowRight",
        40 => "ArrowDown",
        46 => "Delete",
        186 => "Semicolon",
        187 => "Equal",
        188 => "Comma",
        189 => "Minus",
        190 => "Period",
        191 => "Slash",
        192 => "Backquote",
        219 => "BracketLeft",
        220 => "Backslash",
        221 => "BracketRight",
        222 => "Quote",
        _ => return None,
    };
    Some(s.into())
}
unsafe extern "system" fn wnd(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg == WM_DESTROY {
        PostQuitMessage(0);
        return 0;
    }
    if msg == WM_GETMINMAXINFO {
        let m = &mut *(l as *mut MINMAXINFO);
        m.ptMinTrackSize = POINT { x: 770, y: 514 };
        return 0;
    }
    if msg == WM_DRAWITEM {
        let item = &*(l as *const DRAWITEMSTRUCT);
        if item.CtlType == ODT_BUTTON {
            let white = item.CtlID == 1 || item.CtlID == 5;
            fill(
                item.hDC,
                item.rcItem,
                if white {
                    if item.CtlID == 5 && item.rcItem.right < 100 {
                        0x201910
                    } else {
                        BG
                    }
                } else {
                    WHITE
                },
            );
            let color = if item.CtlID == 5 {
                RED
            } else if item.CtlID == 1 {
                WHITE
            } else {
                BLUE
            };
            rounded(
                item.hDC,
                item.rcItem,
                if item.itemState & ODS_SELECTED != 0 {
                    0xb86937
                } else {
                    color
                },
                18,
            );
            text(
                item.hDC,
                item.rcItem,
                &label(item.hwndItem),
                15,
                if item.CtlID == 1 { INK } else { WHITE },
                true,
                true,
            );
            return 1;
        }
    }
    let handled = APP.with(|cell| {
        let Ok(mut slot) = cell.try_borrow_mut() else {
            return false;
        };
        let Some(a) = slot.as_mut() else { return false };
        match msg {
            WM_PAINT => a.paint(),
            WM_SIZE => {
                if w != SIZE_MINIMIZED as usize {
                    a.layout();
                    a.present();
                }
            }
            WM_TIMER | FRAME_READY => a.tick(),
            WM_COMMAND if (1..=5).contains(&(w & 65535)) && w >> 16 == 0 => {
                if let Err(e) = a.act(w & 65535) {
                    a.note = e.to_string();
                    a.repaint();
                }
            }
            WM_KILLFOCUS => a.release(),
            WM_DISPLAYCHANGE | WM_HOTKEY => a.stop(),
            WM_WTSSESSION_CHANGE
                if matches!(
                    w as u32,
                    WTS_SESSION_LOCK | WTS_CONSOLE_DISCONNECT | WTS_REMOTE_DISCONNECT
                ) =>
            {
                a.stop()
            }
            WM_POWERBROADCAST if w == 4 => a.stop(),
            WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP
            | WM_MBUTTONDOWN | WM_MBUTTONUP | WM_MOUSEWHEEL
                if a.page == Page::View =>
            {
                a.mouse(msg, w, l)
            }
            WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP if a.focused => {
                if w == 27 {
                    a.release();
                } else if w == 0x73 && msg == WM_SYSKEYDOWN {
                    return false;
                } else if let Some(code) = key(w, l) {
                    let down = matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN);
                    if !down || l & (1 << 30) == 0 {
                        a.input(false, json!({"kind":"key","code":code,"down":down}));
                    }
                }
            }
            _ => return false,
        }
        true
    });
    if handled {
        0
    } else {
        DefWindowProcW(hwnd, msg, w, l)
    }
}
pub fn run() {
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_UNAWARE_GDISCALED);
        let instance = GetModuleHandleW(null());
        let class = wide("SwiftLinkDesktop");
        let wc = WNDCLASSW {
            hInstance: instance,
            lpfnWndProc: Some(wnd),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hIcon: LoadIconW(null_mut(), IDI_APPLICATION),
            lpszClassName: class.as_ptr(),
            ..Default::default()
        };
        if RegisterClassW(&wc) == 0 {
            return;
        }
        let hwnd = CreateWindowExW(
            0,
            class.as_ptr(),
            wide("SwiftLink").as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            896,
            592,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        if hwnd.is_null() {
            return;
        }
        let mut app = App::new(hwnd);
        app.layout();
        let edit = app.edit;
        let font = app.font;
        APP.with(|s| {
            s.replace(Some(app));
        });
        WTSRegisterSessionNotification(hwnd, 0);
        RegisterHotKey(hwnd, 1, MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT, 0x7b);
        ShowWindow(hwnd, SW_SHOWNORMAL);
        SetTimer(hwnd, 1, 60, None);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if msg.hwnd == edit && msg.message == WM_KEYDOWN && msg.wParam == 13 {
                SendMessageW(hwnd, WM_COMMAND, 3, 0);
                continue;
            }
            if msg.message == WM_KEYDOWN
                && msg.wParam == 9
                && GetFocus() != hwnd
                && IsDialogMessageW(hwnd, &msg) != 0
            {
                continue;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        APP.with(|s| {
            if let Some(mut a) = s.take() {
                if let Some(l) = a.link.take() {
                    l.stop.send_replace(true);
                }
                a.rt.shutdown_timeout(std::time::Duration::from_secs(2));
            }
        });
        DeleteObject(font);
    }
}
