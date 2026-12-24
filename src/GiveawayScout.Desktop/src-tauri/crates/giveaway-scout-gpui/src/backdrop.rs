//! Backdrop for the GPUI dialog. Only the client area of this window is used.
//! There is no desktop readback, file I/O or retained copy of the full frame.
use gpui::{RenderImage, Window};
use image::{Frame, Rgba, RgbaImage};
#[cfg(windows)]
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::sync::Arc;
#[cfg(windows)]
use windows::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Gdi::*,
    Storage::Xps::{PRINT_WINDOW_FLAGS, PW_CLIENTONLY, PrintWindow},
    UI::WindowsAndMessaging::{GetClientRect, IsIconic, IsWindowVisible},
};

fn texture(data: RgbaImage) -> Arc<RenderImage> {
    // RenderImage expects BGRA bytes, the native format of our DIB.
    Arc::new(RenderImage::new(vec![Frame::new(data)]))
}

pub fn glow() -> Arc<RenderImage> {
    texture(RgbaImage::from_fn(128, 128, |x, y| {
        let t = (1. - (x as f32).hypot(y as f32) / 128.).max(0.) * 0.15;
        Rgba([209, 114, 92, (255. * t).round() as u8])
    }))
}

// The last few pixels inside the lower-right client margin always show
// Scout's #151925 base. The upper-left blue glow is dimmed by a modal.
// DWM can return a successful PrintWindow with a previous modal or a
// partially populated surface while resizing. In that
// case let the next frame retry instead of freezing a second dialog in place.
#[cfg(any(windows, test))]
fn complete_frame(pixels: &[u8], width: usize, height: usize) -> bool {
    // The undimmed glow measures 63 in the blue channel, the overlay 53.
    if pixels[(2 * width + 2) * 4] < 57 {
        return false;
    }
    let at = ((height - 3) * width + width - 3) * 4;
    pixels[at..at + 3]
        .iter()
        .zip([0x25, 0x19, 0x15])
        .all(|(value, expected)| value.abs_diff(expected) <= 3)
}

#[cfg(windows)]
struct Surface(HDC, HBITMAP, HGDIOBJ);
#[cfg(windows)]
impl Drop for Surface {
    fn drop(&mut self) {
        // SAFETY: restore the DC's original bitmap before releasing our objects.
        unsafe {
            let _ = SelectObject(self.0, self.2);
            let _ = DeleteObject(self.1.into());
            let _ = DeleteDC(self.0);
        }
    }
}

#[cfg(not(windows))]
pub fn blur(_: &Window) -> Option<Arc<RenderImage>> {
    None
}

#[cfg(windows)]
pub fn blur(w: &Window) -> Option<Arc<RenderImage>> {
    let RawWindowHandle::Win32(win) = HasWindowHandle::window_handle(w).ok()?.as_raw() else {
        return None;
    };
    let hwnd = HWND(win.hwnd.get() as _);
    // SAFETY: the window is borrowed on its owner thread. A 32-bit top-down
    // DIB has exactly four bytes per pixel with no extra row alignment.
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return None;
        }
        let mut r = RECT::default();
        GetClientRect(hwnd, &mut r).ok()?;
        if r.right < 4 || r.bottom < 4 || i64::from(r.right) * i64::from(r.bottom) > 8_500_000 {
            return None;
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: r.right,
                biHeight: -r.bottom,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let bitmap = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        let dc = CreateCompatibleDC(None);
        if dc.is_invalid() {
            let _ = DeleteObject(bitmap.into());
            return None;
        }
        let old = SelectObject(dc, bitmap.into());
        let surface = Surface(dc, bitmap, old);
        if old.is_invalid() || bits.is_null() {
            return None;
        }
        const RENDER_FULL_CONTENT: u32 = 2;
        if !PrintWindow(
            hwnd,
            dc,
            PRINT_WINDOW_FLAGS(PW_CLIENTONLY.0 | RENDER_FULL_CONTENT),
        )
        .as_bool()
            || !GdiFlush().as_bool()
        {
            return None;
        }
        let (width, height) = (r.right as usize, r.bottom as usize);
        let pixels = std::slice::from_raw_parts(bits.cast::<u8>(), width * height * 4);
        if !complete_frame(pixels, width, height) {
            return None;
        }
        let stride = (2. * w.scale_factor()).round().clamp(2., 6.) as usize;
        let small =
            RgbaImage::from_fn((width / stride) as u32, (height / stride) as u32, |x, y| {
                let at = (y as usize * stride * width + x as usize * stride) * 4;
                let mut out = [0u8; 4];
                for (i, channel) in out[..3].iter_mut().enumerate() {
                    let p = at + i;
                    *channel = ((pixels[p] as u16
                        + pixels[p + 4] as u16
                        + pixels[p + width * 4] as u16
                        + pixels[p + width * 4 + 4] as u16)
                        / 4) as u8;
                }
                out[3] = 255;
                Rgba(out)
            });
        drop(surface);
        Some(texture(image::imageops::fast_blur(
            &small,
            3. * w.scale_factor() / stride as f32,
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::complete_frame;

    #[test]
    fn rejects_a_stale_dialog_or_partially_painted_resize() {
        let home = [37, 25, 21, 255];
        let mut frame = home.repeat(12 * 8);
        let glow = (2 * 12 + 2) * 4;
        frame[glow] = 63;
        assert!(complete_frame(&frame, 12, 8));
        frame[glow] = 53;
        assert!(!complete_frame(&frame, 12, 8));
        frame[glow] = 63;
        for row in frame.as_chunks_mut::<{ 12 * 4 }>().0 {
            row[8 * 4..].fill(0);
        }
        assert!(!complete_frame(&frame, 12, 8));
        let dimmed = [19, 14, 11, 255].repeat(12 * 8);
        assert!(!complete_frame(&dimmed, 12, 8));
    }
}
