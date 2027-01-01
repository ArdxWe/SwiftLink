// Window ownership stays on the message thread. Workers exchange only plain data.
#![allow(unsafe_op_in_unsafe_fn)]
use crate::{Action, Event, pair::Cloud, render::Renderer, session, video::Frame};
use serde_json::json;
use std::{
    cell::RefCell,
    ptr::{null, null_mut},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, watch};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::{LibraryLoader::GetModuleHandleW, RemoteDesktop::*},
    UI::{Controls::*, HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};
const FRAME_READY: u32 = WM_APP + 1;
const EVENT_READY: u32 = WM_APP + 2;
const TIMER_TICK: usize = 1;
const TIMER_MOVE: usize = 2;
const MOVE_INTERVAL: Duration = Duration::from_millis(4);
const BLUE: u32 = 0xeb6325;
const INK: u32 = 0x261c17;
const MUTED: u32 = 0x7c726b;
const RED: u32 = 0x3b3be0;
const BG: u32 = 0xf7f6f5;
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
    brand_icon: HICON,
    rt: tokio::runtime::Runtime,
    link: Option<Link>,
    page: Page,
    note: String,
    code: String,
    codec: String,
    route: &'static str,
    control: bool,
    focused: bool,
    upscale: bool,
    seq: u64,
    last_move: Option<Instant>,
    pending_move: Option<(f64, f64)>,
    area: RECT,
    windowed: Option<(isize, WINDOWPLACEMENT)>,
    renderer: Option<Renderer>,
    software: bool,
    bgra: Vec<u8>,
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
        wide("Segoe UI").as_ptr(),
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
        SendMessageW(edit, EM_SETCUEBANNER, 1, wide("000000").as_ptr() as _);
        let video = child(hwnd, "STATIC", WS_DISABLED, 11);
        let buttons =
            std::array::from_fn(|i| child(hwnd, "BUTTON", WS_TABSTOP | BS_OWNERDRAW as u32, i + 1));
        let brand_icon = LoadImageW(
            GetModuleHandleW(null()),
            1 as *const u16,
            IMAGE_ICON,
            32,
            32,
            LR_SHARED,
        ) as HICON;
        Self {
            hwnd,
            edit,
            video,
            buttons,
            font: f,
            brand_icon,
            rt: tokio::runtime::Runtime::new().unwrap(),
            link: None,
            page: Page::Home,
            note: "Ready".into(),
            code: String::new(),
            codec: String::new(),
            route: "Direct UDP",
            control: false,
            focused: false,
            upscale: false,
            seq: 0,
            last_move: None,
            pending_move: None,
            area: RECT::default(),
            windowed: None,
            renderer: None,
            software: false,
            bgra: Vec::new(),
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
                self.button(2, "Generate Code", bounds(x - 313, y + 72, 274, 43));
                place(self.edit, bounds(x + 41, y + 79, 156, 30));
                self.button(3, "Join", bounds(x + 215, y + 72, 98, 43));
            }
            Page::View => {
                if self.windowed.is_none() {
                    self.button(1, if self.upscale { "Use 1:1" } else { "Fit window" },
                                bounds(w - 406, 9, 120, 34));
                    self.button(4, "Full screen (F11)", bounds(w - 276, 9, 150, 34));
                    self.button(5, "Disconnect", bounds(w - 114, 9, 100, 34));
                }
                self.position_video();
            }
            _ => {
                self.button(
                    5,
                    if self.page == Page::Wait || self.page == Page::Code {
                        "Cancel"
                    } else {
                        "Disconnect"
                    },
                    bounds(x - 60, y + 143, 120, 38),
                );
                if self.page == Page::Verify(true) {
                    self.button(2, "View Only", bounds(x - 205, y + 63, 177, 44));
                    self.button(3, "Allow Control", bounds(x - 12, y + 63, 217, 44));
                } else if self.page == Page::Share {
                    self.button(
                        4,
                        if self.control {
                            "Revoke Control"
                        } else {
                            "Allow Control"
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
            if self.windowed.is_some() {
                return;
            }
            let size = self
                .last
                .as_ref()
                .map_or_else(String::new, |f| format!("{}×{}   ·   ", f.w, f.h));
            text(
                dc,
                bounds(20, 0, w - 435, 51),
                &format!(
                    "{}   ·   {size}{}",
                    self.route,
                    if self.focused {
                        "Controlling   ·   Esc to release"
                    } else if self.control {
                        "Click to control"
                    } else {
                        "View only"
                    }
                ),
                15,
                WHITE,
                false,
                true,
            );
            if self.last.is_none() {
                text(
                    dc,
                    bounds(0, y - 20, w, 40),
                    "Waiting for video…",
                    16,
                    WHITE,
                    true,
                    false,
                )
            }
            return;
        }
        if !self.brand_icon.is_null() {
            DrawIconEx(
                dc,
                x - 348,
                y - 201,
                self.brand_icon,
                32,
                32,
                0,
                null_mut(),
                DI_NORMAL,
            );
        } else {
            rounded(dc, bounds(x - 348, y - 201, 32, 32), BLUE, 14);
            text(
                dc,
                bounds(x - 348, y - 202, 32, 32),
                "S",
                19,
                WHITE,
                true,
                true,
            );
        }
        text(
            dc,
            bounds(x - 305, y - 205, 200, 40),
            "SwiftLink",
            22,
            INK,
            false,
            true,
        );
        if self.page == Page::Home {
            rounded(dc, bounds(x - 350, y - 145, 700, 296), WHITE, 32);
            fill(dc, bounds(x, y - 109, 1, 220), BG);
            for (cx, accent, tint, symbol, title, caption) in [
                (x - 176, BLUE, 0xfceee6, "↑", "Share", "Host this PC"),
                (
                    x + 176,
                    0xd9466d,
                    0xf9edf3,
                    "→",
                    "Connect",
                    "Enter a 6-digit code",
                ),
            ] {
                rounded(dc, bounds(cx - 28, y - 96, 56, 56), tint, 24);
                text(
                    dc,
                    bounds(cx - 28, y - 98, 56, 56),
                    symbol,
                    24,
                    accent,
                    true,
                    true,
                );
                text(
                    dc,
                    bounds(cx - 169, y - 20, 338, 34),
                    title,
                    21,
                    INK,
                    true,
                    true,
                );
                text(
                    dc,
                    bounds(cx - 169, y + 16, 338, 26),
                    caption,
                    14,
                    MUTED,
                    true,
                    false,
                );
            }
            fill(dc, bounds(x + 42, y + 113, 154, 2), 0xe6e1dc);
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
                "Verify PIN",
                self.code.as_str(),
                if host {
                    "Confirm both screens show the same PIN."
                } else {
                    "Waiting for host approval…"
                },
            ),
            Page::Code => (
                "Pairing Code",
                self.code.as_str(),
                "One-time · Expires in 3 min",
            ),
            Page::Share => (
                "Sharing",
                if self.control {
                    "Control Active"
                } else {
                    "View Only"
                },
                self.codec.as_str(),
            ),
            _ => ("SwiftLink", "Connecting", &self.note[..]),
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
    unsafe fn toggle_scale(&mut self) {
        self.upscale = !self.upscale;
        SetFocus(self.hwnd);
        self.layout();
        self.present();
    }
    unsafe fn leave_fullscreen(&mut self) {
        if let Some((style, placement)) = self.windowed.take() {
            SetWindowLongPtrW(self.hwnd, GWL_STYLE, style);
            SetWindowPlacement(self.hwnd, &placement);
            SetWindowPos(
                self.hwnd,
                null_mut(),
                0,
                0,
                0,
                0,
                SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }
    unsafe fn toggle_fullscreen(&mut self) {
        if self.windowed.is_some() {
            self.leave_fullscreen();
        } else {
            let mut monitor = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let mut placement = WINDOWPLACEMENT {
                length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
                ..Default::default()
            };
            if GetWindowPlacement(self.hwnd, &mut placement) == 0
                || GetMonitorInfoW(
                    MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST),
                    &mut monitor,
                ) == 0
            {
                return;
            }
            let style = GetWindowLongPtrW(self.hwnd, GWL_STYLE);
            self.windowed = Some((style, placement));
            if IsZoomed(self.hwnd) != 0 {
                ShowWindow(self.hwnd, SW_RESTORE);
            }
            let r = monitor.rcMonitor;
            SetWindowLongPtrW(
                self.hwnd,
                GWL_STYLE,
                (style & !((WS_OVERLAPPEDWINDOW | WS_MAXIMIZE) as isize)) | WS_POPUP as isize,
            );
            if SetWindowPos(
                self.hwnd,
                HWND_TOP,
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                SWP_FRAMECHANGED | SWP_NOACTIVATE,
            ) == 0
            {
                self.leave_fullscreen();
            }
        }
        SetFocus(self.hwnd);
        self.layout();
        self.present();
    }
    unsafe fn stop(&mut self) {
        self.restore_pointer();
        self.leave_fullscreen();
        if let Some(link) = self.link.take() {
            link.stop.send_replace(true);
        }
        self.page = Page::Home;
        self.focused = false;
        self.control = false;
        self.seq = 0;
        self.last_move = None;
        self.pending_move = None;
        KillTimer(self.hwnd, TIMER_MOVE);
        self.renderer = None;
        self.software = false;
        self.bgra.clear();
        self.last = None;
        self.codec.clear();
        self.code.clear();
        self.note = "Disconnected".into();
        ReleaseCapture();
        SetWindowTextW(self.edit, wide("").as_ptr());
        self.layout();
    }
    unsafe fn start(&mut self, join: bool) -> anyhow::Result<()> {
        let code = if join {
            let c = label(self.edit);
            anyhow::ensure!(
                c.len() == 6 && c.bytes().all(|x| x.is_ascii_digit()),
                "Enter a 6-digit code"
            );
            Some(c)
        } else {
            anyhow::ensure!(
                GetSystemMetrics(SM_CMONITORS) == 1,
                "Single display required for sharing"
            );
            None
        };
        let cloud = Cloud::new()?;
        let (tx, mut raw_events) = mpsc::unbounded_channel();
        let (ui_tx, events) = mpsc::unbounded_channel();
        let (actions, rx) = mpsc::channel(200);
        let (send, frames) = watch::channel(None);
        let (stop, signal) = watch::channel(false);
        // Wake the window immediately on new video or control events without waiting for WM_TIMER.
        let mut ready = frames.clone();
        let window = self.hwnd as usize;
        self.rt.spawn(async move {
            while ready.changed().await.is_ok() {
                unsafe {
                    PostMessageW(window as HWND, FRAME_READY, 0, 0);
                }
            }
        });
        self.rt.spawn(async move {
            while let Some(ev) = raw_events.recv().await {
                if ui_tx.send(ev).is_err() {
                    break;
                }
                unsafe {
                    PostMessageW(window as HWND, EVENT_READY, 0, 0);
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
        self.note = "Connecting to signaling…".into();
        self.layout();
        self.rt.spawn(async move {
            let res = session::run(cloud, code, tx.clone(), rx, send, signal, true).await;
            let _ = tx.send(Event::Done(
                res.err()
                    .map(|e| e.to_string())
                    .unwrap_or_else(|| "Disconnected".into()),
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
            (Page::View, 1) => self.toggle_scale(),
            (Page::View, 4) => self.toggle_fullscreen(),
            (Page::Home, 2 | 3) => self.start(id == 3)?,
            (Page::Verify(true), 2 | 3) | (Page::Share, 4) => {
                let allow = if id == 4 { !self.control } else { id == 3 };
                if allow && MessageBoxW(self.hwnd,wide("The remote peer will see your main display and control keyboard & mouse. Confirm the PIN matches.").as_ptr(),wide("Allow remote control?").as_ptr(),MB_YESNO|MB_ICONWARNING|MB_DEFBUTTON2)!=IDYES{return Ok(())}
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
                    self.route = "TURN Relay";
                    self.note = "Direct failed, trying TURN relay…".into();
                }
                Event::Connecting => {
                    self.route = "Direct UDP";
                    self.page = Page::Wait;
                    self.note = "Trying direct UDP…".into();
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
                    self.restore_pointer();
                    if self.page != Page::View {
                        SetFocus(self.hwnd);
                    }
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
            let bar = if self.windowed.is_some() { 0 } else { 52 };
            if r.right < 1 || r.bottom <= bar {
                return;
            }
            let (w, h) = video_size(r.right, r.bottom - bar, f.w, f.h, self.upscale);
            self.area = bounds((r.right - w) / 2, (r.bottom + bar - h) / 2, w, h);
            place(self.video, self.area);
        }
    }
    unsafe fn present(&mut self) {
        let Some(f) = &self.last else { return };
        if IsIconic(self.hwnd) != 0 || self.page != Page::View {
            return;
        }
        let r = rect(self.video);
        if r.right <= 0 || r.bottom <= 0 {
            return;
        }
        let viewport = (r.right as u32, r.bottom as u32);
        if self.renderer.as_ref().is_some_and(|r| {
            r.size != (f.w, f.h) || r.full_range != f.full_range || r.bt709 != f.bt709
        }) {
            self.renderer = None
        }
        if !self.software {
            if self.renderer.is_none() {
                self.renderer = Renderer::new(self.video, f, viewport).ok();
            }
            if self
                .renderer
                .as_mut()
                .is_some_and(|r| r.show(f, viewport).is_ok())
            {
                return;
            }
            self.renderer = None;
            self.software = true
        }
        f.to_bgra(&mut self.bgra);
        let dc = GetDC(self.video);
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
        SetStretchBltMode(dc, HALFTONE);
        SetBrushOrgEx(dc, 0, 0, null_mut());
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
            self.bgra.as_ptr().cast(),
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
    unsafe fn restore_pointer(&mut self) {
        self.pending_move = None;
        self.last_move = None;
        KillTimer(self.hwnd, TIMER_MOVE);
        if self.focused {
            self.focused = false;
            if GetCapture() == self.hwnd {
                ReleaseCapture();
            }
            SetCursor(LoadCursorW(null_mut(), IDC_ARROW));
        }
    }
    unsafe fn release(&mut self) {
        if self.focused {
            self.restore_pointer();
            self.input(false, json!({"kind":"reset"}));
            self.repaint();
        }
    }
    unsafe fn flush_pending_move(&mut self) {
        KillTimer(self.hwnd, TIMER_MOVE);
        if let Some((x, y)) = self.pending_move.take() {
            if self.control && self.focused {
                self.seq += 1;
                self.last_move = Some(Instant::now());
                self.input(true, json!({"kind":"move","x":x,"y":y,"seq":self.seq}));
            }
        }
    }
    unsafe fn mouse(&mut self, msg: u32, w: usize, l: isize) {
        if !self.control || self.last.is_none() {
            return;
        }
        if msg == WM_MOUSEWHEEL {
            if self.focused {
                self.flush_pending_move();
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
        let inside = in_video(r, x, y);
        if down && inside {
            SetFocus(self.hwnd);
            SetCapture(self.hwnd);
            if !self.focused {
                self.focused = true;
                self.repaint();
            }
        }
        // During a drag Windows skips WM_SETCURSOR while we own capture.
        if self.focused && GetCapture() == self.hwnd {
            SetCursor(if inside { null_mut() } else { LoadCursorW(null_mut(), IDC_ARROW) });
        }
        if !self.focused || (!inside && GetCapture() != self.hwnd) {
            return;
        }
        let moving = msg == WM_MOUSEMOVE;
        let norm = |z: i32, n: i32| (z as f64 / n.max(1) as f64).clamp(0., 1.);
        let nx = norm(x - r.left, r.right - r.left);
        let ny = norm(y - r.top, r.bottom - r.top);
        if moving {
            let now = Instant::now();
            if self
                .last_move
                .is_none_or(|prev| now.duration_since(prev) >= MOVE_INTERVAL)
            {
                self.pending_move = None;
                KillTimer(self.hwnd, TIMER_MOVE);
                self.last_move = Some(now);
                self.seq += 1;
                self.input(true, json!({"kind":"move","x":nx,"y":ny,"seq":self.seq}));
            } else {
                let schedule = self.pending_move.is_none();
                self.pending_move = Some((nx, ny));
                if schedule {
                    SetTimer(
                        self.hwnd,
                        TIMER_MOVE,
                        MOVE_INTERVAL.as_millis() as u32,
                        None,
                    );
                }
            }
            return;
        }
        self.pending_move = None;
        KillTimer(self.hwnd, TIMER_MOVE);
        let button = match msg {
            WM_LBUTTONDOWN | WM_LBUTTONUP => 0,
            WM_MBUTTONDOWN | WM_MBUTTONUP => 1,
            _ => 2,
        };
        if !down {
            ReleaseCapture();
        } else {
            self.last_move = None;
        }
        self.seq += 1;
        self.input(
            false,
            json!({"kind":"button","x":nx,"y":ny,"seq":self.seq,"button":button,"down":down}),
        );
    }
}
unsafe fn label(h: HWND) -> String {
    let mut buf = [0u16; 160];
    let n = GetWindowTextW(h, buf.as_mut_ptr(), 160);
    String::from_utf16_lossy(&buf[..n as usize])
}
fn in_video(r: RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}
fn video_size(width: i32, height: i32, source_w: u32, source_h: u32, upscale: bool) -> (i32, i32) {
    if !upscale && width >= source_w as i32 && height >= source_h as i32 {
        return (source_w as i32, source_h as i32);
    }
    let scale = (width as f64 / source_w as f64).min(height as f64 / source_h as f64);
    (
        ((source_w as f64 * scale).round() as i32).max(1),
        ((source_h as f64 * scale).round() as i32).max(1),
    )
}

#[test]
fn video_fits_both_axes() {
    let fit_video = |w, h, sw, sh| video_size(w, h, sw, sh, true);
    assert_eq!(video_size(3840, 2160, 2560, 1440, false), (2560, 1440));
    assert_eq!(video_size(3840, 2160, 2560, 1440, true), (3840, 2160));
    assert_eq!(video_size(960, 600, 2560, 1440, false), (960, 540));
    let area = bounds(640, 360, 2560, 1440);
    assert!(in_video(area, 640, 360) && in_video(area, 3199, 1799));
    assert!(!in_video(area, 639, 360) && !in_video(area, 3200, 1800));
    assert_eq!(fit_video(1920, 1080, 1920, 1080), (1920, 1080));
    assert_eq!(fit_video(2560, 1440, 2560, 1440), (2560, 1440));
    assert_eq!(fit_video(3440, 1440, 2560, 1440), (2560, 1440));
    assert_eq!(fit_video(800, 600, 1920, 1080), (800, 450));
    assert_eq!(fit_video(1200, 600, 640, 480), (800, 600));
    assert_eq!(fit_video(801, 601, 1080, 1920), (338, 601));
    assert_eq!(fit_video(1280, 720, 1280, 720), (1280, 720));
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
                    if item.CtlID == 5 && item.rcItem.right <= 100 {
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
    if msg == WM_SETCURSOR && l as u16 == HTCLIENT as u16 {
        let hide = APP.with(|cell| {
            let Ok(slot) = cell.try_borrow() else { return false };
            let Some(a) = slot.as_ref() else { return false };
            let mut point = POINT::default();
            a.page == Page::View && a.control && a.focused
                && GetCursorPos(&mut point) != 0 && ScreenToClient(hwnd, &mut point) != 0
                && in_video(a.area, point.x, point.y)
        });
        if hide {
            SetCursor(null_mut());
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
            WM_DPICHANGED if a.windowed.is_none() => {
                let r = &*(l as *const RECT);
                SetWindowPos(
                    hwnd,
                    null_mut(),
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                a.layout();
                a.present();
            }
            WM_SIZE => {
                if w != SIZE_MINIMIZED as usize {
                    a.layout();
                    a.present();
                }
            }
            WM_TIMER if w == TIMER_MOVE => a.flush_pending_move(),
            WM_TIMER | FRAME_READY | EVENT_READY => a.tick(),
            WM_COMMAND if (1..=5).contains(&(w & 65535)) && w >> 16 == 0 => {
                if let Err(e) = a.act(w & 65535) {
                    a.note = e.to_string();
                    a.repaint();
                }
            }
            WM_KILLFOCUS | WM_CANCELMODE | WM_CAPTURECHANGED => a.release(),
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
            WM_KEYDOWN | WM_SYSKEYDOWN if a.page == Page::View && w == VK_F10 as usize => {
                if l & (1 << 30) == 0 {
                    a.toggle_scale();
                }
            }
            WM_KEYUP | WM_SYSKEYUP if a.page == Page::View && w == VK_F10 as usize => {}
            WM_KEYDOWN if a.page == Page::View && w == VK_F11 as usize => {
                if l & (1 << 30) == 0 {
                    a.toggle_fullscreen();
                }
            }
            WM_KEYDOWN if a.windowed.is_some() && w == VK_ESCAPE as usize => {
                a.release();
                if a.windowed.is_some() {
                    a.toggle_fullscreen();
                }
            }
            WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP if a.focused => {
                if w == 27 {
                    a.release();
                } else if w == 0x73 && msg == WM_SYSKEYDOWN {
                    return false;
                } else if let Some(code) = key(w, l) {
                    let down = matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN);
                    if !down || l & (1 << 30) == 0 {
                        a.flush_pending_move();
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
        // Keep the video HWND, swap chain and pointer coordinates in physical pixels.
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let instance = GetModuleHandleW(null());
        let class = wide("SwiftLinkDesktop");
        let big_icon = LoadImageW(
            instance,
            1 as *const u16,
            IMAGE_ICON,
            GetSystemMetrics(SM_CXICON),
            GetSystemMetrics(SM_CYICON),
            LR_SHARED,
        ) as HICON;
        let small_icon = LoadImageW(
            instance,
            1 as *const u16,
            IMAGE_ICON,
            GetSystemMetrics(SM_CXSMICON),
            GetSystemMetrics(SM_CYSMICON),
            LR_SHARED,
        ) as HICON;
        let wc = WNDCLASSW {
            hInstance: instance,
            lpfnWndProc: Some(wnd),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hIcon: if big_icon.is_null() {
                LoadIconW(null_mut(), IDI_APPLICATION)
            } else {
                big_icon
            },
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
            (896 * GetDpiForSystem() / 96) as i32,
            (592 * GetDpiForSystem() / 96) as i32,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        if hwnd.is_null() {
            return;
        }
        if !big_icon.is_null() {
            SendMessageW(hwnd, WM_SETICON, ICON_BIG as _, big_icon as _);
        }
        if !small_icon.is_null() {
            SendMessageW(hwnd, WM_SETICON, ICON_SMALL as _, small_icon as _);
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
        SetTimer(hwnd, TIMER_TICK, 250, None);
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
