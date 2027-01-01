use windows_sys::Win32::Foundation::RECT;

#[derive(Clone, Copy, Default, PartialEq)]
pub enum Zoom {
    #[default]
    Auto,
    Fit,
    Scale(f64),
}

#[derive(Clone, Copy, Default)]
pub struct View {
    pub area: RECT,
    pub source: RECT,
    pub scale: f64,
    client: RECT,
    frame: (i32, i32),
}

impl View {
    pub fn new(client: RECT, frame: (u32, u32), mode: Zoom, center: (f64, f64)) -> Self {
        let (w, h) = (frame.0 as i32, frame.1 as i32);
        let (cw, ch) = (client.right - client.left, client.bottom - client.top);
        let fit = (cw as f64 / w as f64).min(ch as f64 / h as f64);
        let scale = match mode {
            Zoom::Auto => fit.min(1.0),
            Zoom::Fit => fit,
            Zoom::Scale(value) => value,
        };
        // Bound the swap chain to the visible area and align the NV12 crop to
        // chroma samples. Input and both renderers use this exact crop.
        let axis = |origin: i32, space: i32, length: i32, focus: f64| {
            let mut pixels = ((length as f64 * scale).round() as i32).clamp(1, space);
            // Keep true 1:1 even when the available dimension is odd.
            if scale == 1.0 && pixels > 1 {
                pixels &= !1;
            }
            let mut offset = origin + (space - pixels) / 2;
            let mut extent = if scale == 1.0 {
                pixels.max(2)
            } else if pixels < space || scale <= fit {
                length
            } else {
                (2 * (pixels as f64 / (2.0 * scale)).round() as i32).clamp(2, length)
            };
            let mut start = (2 * ((focus * length as f64 - extent as f64 / 2.0) / 2.0).round() as i32)
                .clamp(0, length - extent);
            // While the full frame still fits, honor the zoom anchor by moving
            // the destination. Crop only if that placement would leave the client.
            if extent == length && pixels < space {
                let dest0 = offset - ((focus - 0.5) * pixels as f64).round() as i32;
                let dest1 = dest0 + pixels;
                if dest0 >= origin && dest1 <= origin + space {
                    offset = dest0;
                    start = 0;
                } else {
                    let vis0 = dest0.max(origin);
                    let vis1 = dest1.min(origin + space);
                    pixels = (vis1 - vis0).max(1);
                    if scale == 1.0 && pixels > 1 {
                        pixels &= !1;
                    }
                    offset = if scale == 1.0 && vis0 > origin { vis1 - pixels } else { vis0 };
                    extent = if scale == 1.0 {
                        pixels.max(2)
                    } else {
                        (2 * (pixels as f64 / (2.0 * scale)).round() as i32).clamp(2, length)
                    };
                    start = if scale == 1.0 {
                        (offset - dest0).clamp(0, length - extent) & !1
                    } else {
                        (2 * (((vis0 - dest0) as f64 / scale) / 2.0).round() as i32)
                            .clamp(0, length - extent)
                    };
                }
            }
            (offset, offset + pixels, start, start + extent)
        };
        let (left, right, x0, x1) = axis(client.left, cw, w, center.0);
        let (top, bottom, y0, y1) = axis(client.top, ch, h, center.1);
        Self {
            area: RECT { left, top, right, bottom },
            source: RECT { left: x0, top: y0, right: x1, bottom: y1 },
            client,
            frame: (w, h),
            scale,
        }
    }

    pub fn clipped(self) -> bool {
        let s = self.source;
        (s.right - s.left, s.bottom - s.top) != self.frame
    }

    pub fn contains(self, x: i32, y: i32) -> bool {
        let a = self.area;
        x >= a.left && x < a.right && y >= a.top && y < a.bottom
    }

    pub fn remote(self, x: i32, y: i32) -> (f64, f64) {
        let a = self.area;
        let s = self.source;
        let axis = |p: i32, lo: i32, hi: i32, start: i32, end: i32, length: i32| {
            let t = ((p - lo) as f64 / (hi - lo) as f64).clamp(0.0, 1.0);
            (start as f64 + t * (end - start) as f64) / length as f64
        };
        (
            axis(x, a.left, a.right, s.left, s.right, self.frame.0),
            axis(y, a.top, a.bottom, s.top, s.bottom, self.frame.1),
        )
    }

    // Keep the selected point under the pointer when zooming or dragging.
    pub fn center_for(self, point: (f64, f64), x: i32, y: i32, scale: f64) -> (f64, f64) {
        let a = self.client;
        let dx = x as f64 - (a.left + a.right) as f64 / 2.0;
        let dy = y as f64 - (a.top + a.bottom) as f64 / 2.0;
        (
            (point.0 - dx / (scale * self.frame.0 as f64)).clamp(0.0, 1.0),
            (point.1 - dy / (scale * self.frame.1 as f64)).clamp(0.0, 1.0),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(mode: Zoom, center: (f64, f64)) -> View {
        let window = RECT { left: 0, top: 52, right: 1280, bottom: 772 };
        View::new(window, (2560, 1440), mode, center)
    }

    #[test]
    fn native_size_and_fit_differ_in_small_windows() {
        let fit = view(Zoom::Fit, (0.5, 0.5));
        let native = view(Zoom::Scale(1.0), (0.5, 0.5));
        assert!(!fit.clipped());
        assert!(native.clipped());
        assert_eq!(fit.remote(0, 52), (0.0, 0.0));
        assert_eq!(native.remote(0, 52), (0.25, 0.25));
        assert_eq!(native.remote(640, 412), (0.5, 0.5));
        assert_eq!(native.remote(1500, 800), (0.75, 0.75));
        assert!(!native.contains(600, 51));
    }

    #[test]
    fn odd_window_keeps_native_pixels_and_aligned_crop() {
        let window = RECT { left: 0, top: 0, right: 1251, bottom: 709 };
        let v = View::new(window, (1920, 1080), Zoom::Scale(1.0), (0.9, 0.05));
        assert_eq!(v.source.right - v.source.left, v.area.right - v.area.left);
        assert_eq!(v.source.bottom - v.source.top, v.area.bottom - v.area.top);
        assert_eq!((v.source.right, v.source.top), (1920, 0));
    }

    #[test]
    fn cursor_anchor_pan_and_edges() {
        let fit = view(Zoom::Fit, (0.5, 0.5));
        let point = fit.remote(320, 232);
        let zoom = view(Zoom::Scale(2.0), fit.center_for(point, 320, 232, 2.0));
        assert_eq!(zoom.remote(320, 232), point);
        let pan = view(Zoom::Scale(2.0), zoom.center_for(point, 640, 412, 2.0));
        assert_eq!(pan.remote(640, 412), point);
        let edge = view(Zoom::Scale(4.0), (1.0, 1.0));
        assert_eq!(edge.remote(1280, 772), (1.0, 1.0));
        let small = view(Zoom::Scale(0.25), (0.5, 0.5));
        assert!(!small.contains(319, 232));
        assert_eq!(small.remote(320, 232), (0.0, 0.0));
    }

    #[test]
    fn pointer_zoom_keeps_anchor_before_crop() {
        let window = RECT { left: 0, top: 0, right: 3840, bottom: 2160 };
        let native = View::new(window, (2560, 1440), Zoom::Scale(1.0), (0.5, 0.5));
        assert!(!native.clipped());
        let point = native.remote(1000, 500);
        let zoom = View::new(
            window,
            (2560, 1440),
            Zoom::Scale(1.2),
            native.center_for(point, 1000, 500, 1.2),
        );
        assert!(!zoom.clipped());
        assert_eq!(zoom.remote(1000, 500), point);
        let closer = View::new(
            window,
            (2560, 1440),
            Zoom::Scale(1.44),
            zoom.center_for(point, 1000, 500, 1.44),
        );
        let kept = closer.remote(1000, 500);
        assert!((kept.0 - point.0).abs() < 1e-3 && (kept.1 - point.1).abs() < 1e-3);
    }
}
