// Native UI and WebRTC run in the same process. No local control port.
mod input;
use input::Controls;
use std::sync::Mutex;
use std::time::{Duration, Instant};

struct Grant {
    id: u64,
    seen: Instant,
    controls: Controls,
}
impl Drop for Grant {
    fn drop(&mut self) {
        self.controls.reset()
    }
}
static ACTIVE: Mutex<Option<Grant>> = Mutex::new(None);
const TTL: Duration = Duration::from_secs(5);

#[unsafe(no_mangle)]
pub extern "C" fn sl_grant() -> u64 {
    if !input::ready() {
        return 0;
    }
    // Also release held buttons if the UI event loop stops responding.
    static WATCH: std::sync::Once = std::sync::Once::new();
    WATCH.call_once(|| {
        std::thread::spawn(|| {
            loop {
                std::thread::sleep(Duration::from_millis(250));
                let mut active = ACTIVE.lock().unwrap();
                if active.as_ref().is_some_and(|g| g.seen.elapsed() >= TTL) {
                    *active = None;
                }
            }
        });
    });
    let mut bytes = [0; 8];
    if getrandom::getrandom(&mut bytes).is_err() {
        return 0;
    }
    let id = u64::from_ne_bytes(bytes).max(1);
    *ACTIVE.lock().unwrap() = Some(Grant {
        id,
        seen: Instant::now(),
        controls: Controls::default(),
    });
    id
}

#[unsafe(no_mangle)]
pub extern "C" fn sl_end(id: u64) {
    let mut active = ACTIVE.lock().unwrap();
    if active.as_ref().is_some_and(|g| g.id == id) {
        *active = None
    }
}

fn dispatch(active: &mut Option<Grant>, id: u64, packet: Option<(bool, &[u8])>) -> bool {
    let Some(g) = active else { return false };
    if g.id != id {
        return false;
    }
    if g.seen.elapsed() >= TTL {
        *active = None;
        return false;
    }
    if let Some((moving, data)) = packet {
        g.controls.apply_packet(moving, data)
    } else {
        g.seen = Instant::now()
    }
    true
}

/// # Safety
/// Caller supplies a readable buffer of length len for this call, or null for a heartbeat.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sl_input(id: u64, ptr: *const u8, len: usize, moving: bool) -> bool {
    let packet = if len == 0 {
        None
    } else {
        if ptr.is_null() || len > 256 {
            return false;
        }
        let data = unsafe { std::slice::from_raw_parts(ptr, len) };
        Some((moving, data))
    };
    dispatch(&mut ACTIVE.lock().unwrap(), id, packet)
}
#[test]
fn requires_recent_authorization() {
    let mut s = None;
    assert!(!dispatch(&mut s, 1, None));
    s = Some(Grant {
        id: 1,
        seen: Instant::now(),
        controls: Controls::default(),
    });
    assert!(!dispatch(&mut s, 2, None));
    assert!(dispatch(&mut s, 1, Some((false, br#"{"kind":"reset"}"#))));
    // Moving channel ignores non-move payloads without breaking authorization.
    assert!(dispatch(
        &mut s,
        1,
        Some((true, br#"{"kind":"key","code":"KeyA","down":true}"#))
    ));
    s.as_mut().unwrap().seen = Instant::now() - TTL;
    assert!(!dispatch(&mut s, 1, None));
    assert!(s.is_none());
}
