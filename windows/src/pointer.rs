use std::ptr::null_mut;
use windows_sys::Win32::UI::WindowsAndMessaging::{CreateCursor, DestroyCursor, HCURSOR};

// Draw just one high-contrast arrow at the physical input position. Older
// peers never acknowledge the request, so their captured cursor stays in use.
pub struct Pointer {
    arrow: HCURSOR,
    pub enabled: bool,
    pub acknowledged: bool,
}

impl Pointer {
    pub fn new() -> Self {
        let mut and = [0xff_u8; 128];
        let mut xor = [0_u8; 128];
        let shape = [
            "#", "##", "#.#", "#..#", "#...#", "#....#", "#.....#", "#......#",
            "#.......#", "#........#", "#.........#", "#..........#", "#...........#",
            "#............#", "#.............#", "#..............#", "#...............#",
            "#.........########", "#.....#...#", "#....##....#", "#...#  #...#",
            "#..#   #....#", "#.#     #...#", "##      #....#", "#        #..##",
            "         ###",
        ];
        for (y, row) in shape.iter().enumerate() {
            for (x, pixel) in row.bytes().enumerate() {
                let i = y * 4 + x / 8;
                let mask = 0x80 >> (x % 8);
                if pixel != b' ' { and[i] &= !mask; }
                if pixel == b'#' { xor[i] |= mask; }
            }
        }
        let arrow = unsafe {
            CreateCursor(null_mut(), 0, 0, 32, 32, and.as_ptr().cast(), xor.as_ptr().cast())
        };
        Self { arrow, enabled: true, acknowledged: false }
    }

    pub fn request(&self, focused: bool) -> &'static [u8] {
        if focused && self.enabled && !self.arrow.is_null() {
            b"cursor-v1:local"
        } else {
            b"cursor-v1:video"
        }
    }

    pub fn cursor(&self) -> HCURSOR {
        if self.acknowledged { self.arrow } else { null_mut() }
    }
}

impl Drop for Pointer {
    fn drop(&mut self) {
        if !self.arrow.is_null() {
            unsafe { DestroyCursor(self.arrow); }
        }
    }
}

#[test]
fn wait_for_host_ack_before_drawing_pointer() {
    let mut p = Pointer::new();
    assert_eq!(p.request(true), b"cursor-v1:local");
    assert!(p.cursor().is_null());
    p.acknowledged = true;
    assert!(!p.cursor().is_null());
    assert_eq!(p.request(false), b"cursor-v1:video");
    p.enabled = false;
    assert_eq!(p.request(true), b"cursor-v1:video");
    p.acknowledged = false;
    assert!(p.cursor().is_null());
}
