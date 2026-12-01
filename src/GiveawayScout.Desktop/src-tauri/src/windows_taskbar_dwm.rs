//! Supplies DWM images only for the minimized main window, on its UI thread.
use std::{cell::RefCell, collections::HashMap, mem::size_of, ptr, rc::Rc, slice};

use windows::{
    Win32::{
        Foundation::{E_FAIL, E_INVALIDARG, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::{
            Dwm::{
                DWM_SIT_DISPLAYFRAME, DWMWA_FORCE_ICONIC_REPRESENTATION, DWMWA_HAS_ICONIC_BITMAP,
                DWMWINDOWATTRIBUTE, DwmInvalidateIconicBitmaps, DwmSetIconicLivePreviewBitmap,
                DwmSetIconicThumbnail, DwmSetWindowAttribute,
            },
            Gdi::{
                BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection,
                DIB_RGB_COLORS, DeleteDC, DeleteObject, GdiFlush, HALFTONE, HBITMAP, HDC, HGDIOBJ,
                SRCCOPY, SelectObject, SetBrushOrgEx, SetStretchBltMode, StretchBlt,
            },
        },
        UI::{
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::{
                GetClientRect, IsIconic, IsWindowVisible, SIZE_MAXIMIZED, SIZE_RESTORED,
                WM_DWMSENDICONICLIVEPREVIEWBITMAP, WM_DWMSENDICONICTHUMBNAIL, WM_NCDESTROY,
                WM_SHOWWINDOW, WM_SIZE,
            },
        },
    },
    core::{Error, Result},
};

const SUBCLASS_ID: usize = 1;
const MAX_BITMAP_BYTES: usize = 64 * 1024 * 1024;
const MAX_THUMBNAIL_EDGE: u32 = 512;

thread_local! {
    // Each native handle is managed only by its owner thread. Keep the registry
    // borrow out of Win32 calls that could dispatch another window message.
    static PREVIEWS: RefCell<HashMap<isize, Rc<RefCell<Preview>>>> = RefCell::new(HashMap::new());
}

pub(crate) struct Frame {
    pub width: u32,
    pub height: u32,
    /// Premultiplied BGRA pixels, top row first.
    pub bgra: Vec<u8>,
}

#[derive(Default)]
struct Preview {
    client_size: Option<Size>,
    minimized_epoch: u64,
    iconic: bool,
    full: Option<Rc<Bitmap>>,
    thumbnail: Option<Rc<Bitmap>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Size {
    width: u32,
    height: u32,
}

impl Size {
    fn fits_within(self, limit: Self) -> Self {
        if self.width <= limit.width && self.height <= limit.height {
            return self;
        }
        let width = u64::from(self.width);
        let height = u64::from(self.height);
        let max_width = u64::from(limit.width);
        let max_height = u64::from(limit.height);
        if max_width * height <= max_height * width {
            Self {
                width: limit.width,
                height: (height * max_width / width).max(1) as u32,
            }
        } else {
            Self {
                width: (width * max_height / height).max(1) as u32,
                height: limit.height,
            }
        }
    }

    fn byte_len(self) -> Result<usize> {
        let pixels = u64::from(self.width) * u64::from(self.height);
        if pixels == 0 || pixels > (MAX_BITMAP_BYTES / 4) as u64 {
            return Err(Error::new(
                E_INVALIDARG,
                "Invalid taskbar preview dimensions",
            ));
        }
        Ok(pixels as usize * 4)
    }
}

/// Install from the main window's UI thread before accepting snapshots.
pub(crate) fn install(hwnd: HWND) -> Result<()> {
    if state(hwnd).is_some() {
        return Ok(());
    }
    if !unsafe { SetWindowSubclass(hwnd, Some(window_proc), SUBCLASS_ID, 0) }.as_bool() {
        return Err(Error::new(
            E_FAIL,
            "Could not install taskbar preview subclass",
        ));
    }
    let preview = Preview {
        client_size: client_size(hwnd),
        ..Preview::default()
    };
    PREVIEWS.with(|previews| {
        previews
            .borrow_mut()
            .insert(hwnd.0 as isize, Rc::new(RefCell::new(preview)));
    });
    Ok(())
}

pub(crate) fn minimized_epoch(hwnd: HWND) -> Option<u64> {
    if !visible_and_minimized(hwnd) {
        return None;
    }
    let preview = state(hwnd)?;
    Some(preview.borrow().minimized_epoch)
}

/// Fall back after a capture failure only for the matching minimized session.
pub(crate) fn use_system_preview(hwnd: HWND, epoch: u64) {
    let Some(preview) = state(hwnd) else {
        return;
    };
    let same_epoch = preview.borrow().minimized_epoch == epoch;
    if same_epoch && visible_and_minimized(hwnd) {
        clear_preview(hwnd, &preview, None);
    }
}

/// Transfers a completed capture from the WebView2 worker to the UI thread.
pub(crate) fn update(hwnd: HWND, frame: Frame) -> Result<bool> {
    let Some(preview) = state(hwnd) else {
        return Ok(false);
    };
    if !visible_and_minimized(hwnd) {
        return Ok(false);
    }

    let full = Bitmap::from_frame(frame)?;
    let client = preview.borrow().client_size;
    let full = match client.map(|limit| full.size.fits_within(limit)) {
        Some(size) if size != full.size => full.resize(size)?,
        _ => full,
    };

    let enable = {
        let mut preview = preview.borrow_mut();
        preview.full = Some(Rc::new(full));
        preview.thumbnail = None;
        !std::mem::replace(&mut preview.iconic, true)
    };
    if enable {
        for attr in [DWMWA_HAS_ICONIC_BITMAP, DWMWA_FORCE_ICONIC_REPRESENTATION] {
            if let Err(error) = set_attr(hwnd, attr, true) {
                clear_preview(hwnd, &preview, None);
                return Err(error);
            }
            if !preview.borrow().iconic {
                if state(hwnd).is_some_and(|current| Rc::ptr_eq(&preview, &current)) {
                    clear_attributes(hwnd);
                }
                return Ok(false);
            }
        }
    }

    if let Err(error) = unsafe { DwmInvalidateIconicBitmaps(hwnd) } {
        clear_preview(hwnd, &preview, None);
        return Err(error);
    }
    Ok(preview.borrow().iconic)
}

fn state(hwnd: HWND) -> Option<Rc<RefCell<Preview>>> {
    PREVIEWS
        .try_with(|previews| previews.borrow().get(&(hwnd.0 as isize)).cloned())
        .ok()
        .flatten()
}

fn visible_and_minimized(hwnd: HWND) -> bool {
    unsafe { IsIconic(hwnd).as_bool() && IsWindowVisible(hwnd).as_bool() }
}

fn client_size(hwnd: HWND) -> Option<Size> {
    let mut rect = RECT::default();
    unsafe { GetClientRect(hwnd, &mut rect) }.ok()?;
    let width = (rect.right - rect.left).try_into().ok()?;
    let height = (rect.bottom - rect.top).try_into().ok()?;
    (width > 0 && height > 0).then_some(Size { width, height })
}

fn set_attr(hwnd: HWND, attr: DWMWINDOWATTRIBUTE, enabled: bool) -> Result<()> {
    let enabled = i32::from(enabled);
    // The DWM flag is a Win32 BOOL, exactly four bytes even on x64.
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            attr,
            (&raw const enabled).cast(),
            size_of::<i32>() as u32,
        )
    }
}

fn clear_attributes(hwnd: HWND) {
    let results = [DWMWA_FORCE_ICONIC_REPRESENTATION, DWMWA_HAS_ICONIC_BITMAP]
        .map(|attr| set_attr(hwnd, attr, false));
    #[cfg(feature = "ui-tests")]
    if results.iter().all(Result::is_ok) {
        crate::ui_tests::preview_diagnostic_record(
            "taskbar-preview-system-restored",
            serde_json::json!({}),
        );
    }
    for result in results {
        if let Err(error) = result {
            log::debug!("could not restore the system taskbar preview attribute: {error}");
        }
    }
}

fn clear_preview(hwnd: HWND, preview: &RefCell<Preview>, client_size: Option<Size>) {
    let was_iconic = {
        let mut preview = preview.borrow_mut();
        if client_size.is_some() {
            preview.client_size = client_size;
        }
        preview.minimized_epoch = preview.minimized_epoch.wrapping_add(1);
        preview.full = None;
        preview.thumbnail = None;
        std::mem::replace(&mut preview.iconic, false)
    };
    if was_iconic {
        clear_attributes(hwnd);
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    if let Some(preview) = state(hwnd) {
        match message {
            WM_NCDESTROY => {
                // Any in-flight update owns another Rc and will see iconic = false.
                preview.borrow_mut().iconic = false;
                let _ =
                    PREVIEWS.try_with(|previews| previews.borrow_mut().remove(&(hwnd.0 as isize)));
                let _ = unsafe { RemoveWindowSubclass(hwnd, Some(window_proc), SUBCLASS_ID) };
            }
            WM_SIZE if matches!(wparam.0 as u32, SIZE_RESTORED | SIZE_MAXIMIZED) => {
                clear_preview(hwnd, &preview, client_size(hwnd));
            }
            WM_SHOWWINDOW if wparam.0 == 0 => clear_preview(hwnd, &preview, None),
            WM_DWMSENDICONICTHUMBNAIL | WM_DWMSENDICONICLIVEPREVIEWBITMAP
                if visible_and_minimized(hwnd) && serve_bitmap(hwnd, &preview, message, lparam) =>
            {
                return LRESULT(0);
            }
            _ => {}
        }
    }
    // Preserve Wry/Tao's window procedure and any other installed subclasses.
    unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
}

fn serve_bitmap(hwnd: HWND, preview: &RefCell<Preview>, message: u32, lparam: LPARAM) -> bool {
    let thumbnail = message == WM_DWMSENDICONICTHUMBNAIL;
    let bitmap = {
        let mut preview = preview.borrow_mut();
        let Some(full) = preview.full.as_ref().filter(|_| preview.iconic).cloned() else {
            return false;
        };
        if thumbnail {
            let width = ((lparam.0 as u32) >> 16).min(MAX_THUMBNAIL_EDGE);
            let height = ((lparam.0 as u32) & 0xffff).min(MAX_THUMBNAIL_EDGE);
            if width == 0 || height == 0 {
                return false;
            }
            let size = full.size.fits_within(Size { width, height });
            if size == full.size {
                full
            } else if let Some(cached) = preview
                .thumbnail
                .as_ref()
                .filter(|image| image.size == size)
            {
                cached.clone()
            } else {
                let resized = match full.resize(size) {
                    Ok(image) => Rc::new(image),
                    Err(error) => {
                        log::debug!("could not scale the taskbar thumbnail: {error}");
                        return false;
                    }
                };
                preview.thumbnail = Some(resized.clone());
                resized
            }
        } else {
            full
        }
    };

    // DWM copies the image. The Rc keeps the original handle alive even if a
    // nested window message drops the cached image while DWM is reading it.
    let result = unsafe {
        if thumbnail {
            DwmSetIconicThumbnail(hwnd, bitmap.handle, DWM_SIT_DISPLAYFRAME)
        } else {
            DwmSetIconicLivePreviewBitmap(hwnd, bitmap.handle, None, DWM_SIT_DISPLAYFRAME)
        }
    };
    if let Err(error) = result {
        log::debug!("could not supply a taskbar preview image: {error}");
        return false;
    }
    #[cfg(feature = "ui-tests")]
    crate::ui_tests::preview_diagnostic_record(
        if thumbnail {
            "taskbar-preview-thumbnail-served"
        } else {
            "taskbar-preview-peek-served"
        },
        serde_json::json!({"width": bitmap.size.width, "height": bitmap.size.height}),
    );
    true
}

struct Bitmap {
    handle: HBITMAP,
    pixels: *mut u8,
    size: Size,
    byte_len: usize,
}

impl Bitmap {
    fn new(size: Size) -> Result<Self> {
        let byte_len = size.byte_len()?;
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size.width as i32,
                biHeight: -(size.height as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..BITMAPINFOHEADER::default()
            },
            ..BITMAPINFO::default()
        };
        let mut pixels = ptr::null_mut();
        let handle =
            unsafe { CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut pixels, None, 0) }?;
        if pixels.is_null() {
            let _ = unsafe { DeleteObject(HGDIOBJ(handle.0)) };
            return Err(Error::new(
                E_FAIL,
                "The taskbar DIB section has no pixel buffer",
            ));
        }
        Ok(Self {
            handle,
            pixels: pixels.cast(),
            size,
            byte_len,
        })
    }

    fn from_frame(frame: Frame) -> Result<Self> {
        let size = Size {
            width: frame.width,
            height: frame.height,
        };
        if frame.bgra.len() != size.byte_len()? {
            return Err(Error::new(
                E_INVALIDARG,
                "The taskbar frame has an invalid pixel buffer",
            ));
        }
        let mut bitmap = Self::new(size)?;
        bitmap.pixels_mut().copy_from_slice(&frame.bgra);
        Ok(bitmap)
    }

    fn pixels_mut(&mut self) -> &mut [u8] {
        // The top-down 32-bit DIB has a four-byte stride per pixel and lives
        // until DeleteObject. Callers access it only outside GDI drawing.
        unsafe { slice::from_raw_parts_mut(self.pixels, self.byte_len) }
    }

    fn resize(&self, size: Size) -> Result<Self> {
        let mut result = Self::new(size)?;
        {
            let source = SelectedBitmap::new(self)?;
            let destination = SelectedBitmap::new(&result)?;
            let scaled = unsafe {
                SetStretchBltMode(destination.dc, HALFTONE) != 0
                    && SetBrushOrgEx(destination.dc, 0, 0, None).as_bool()
                    && StretchBlt(
                        destination.dc,
                        0,
                        0,
                        size.width as i32,
                        size.height as i32,
                        Some(source.dc),
                        0,
                        0,
                        self.size.width as i32,
                        self.size.height as i32,
                        SRCCOPY,
                    )
                    .as_bool()
                    && GdiFlush().as_bool()
            };
            if !scaled {
                return Err(Error::new(E_FAIL, "GDI could not resize the taskbar image"));
            }
        }
        // StretchBlt operates on RGB. Supply an opaque alpha channel for DWM.
        for pixel in result.pixels_mut().as_chunks_mut::<4>().0 {
            pixel[3] = 255;
        }
        Ok(result)
    }
}

impl Drop for Bitmap {
    fn drop(&mut self) {
        let _ = unsafe { DeleteObject(HGDIOBJ(self.handle.0)) };
    }
}

struct SelectedBitmap<'a> {
    dc: HDC,
    previous: HGDIOBJ,
    _bitmap: &'a Bitmap,
}

impl<'a> SelectedBitmap<'a> {
    fn new(bitmap: &'a Bitmap) -> Result<Self> {
        let dc = unsafe { CreateCompatibleDC(None) };
        if dc.is_invalid() {
            return Err(Error::new(E_FAIL, "Could not create the taskbar bitmap DC"));
        }
        let previous = unsafe { SelectObject(dc, HGDIOBJ(bitmap.handle.0)) };
        if previous.is_invalid() {
            let _ = unsafe { DeleteDC(dc) };
            return Err(Error::new(E_FAIL, "Could not select the taskbar bitmap"));
        }
        Ok(Self {
            dc,
            previous,
            _bitmap: bitmap,
        })
    }
}

impl Drop for SelectedBitmap<'_> {
    fn drop(&mut self) {
        unsafe {
            let _ = SelectObject(self.dc, self.previous);
            let _ = DeleteDC(self.dc);
        }
    }
}
