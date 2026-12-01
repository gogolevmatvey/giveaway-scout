use std::{
    cell::Cell,
    io::Cursor,
    rc::Rc,
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

use png::{ColorType, Decoder, Transformations};
use tauri::{WebviewWindow, webview::PlatformWebview};
use tokio::{
    sync::{Semaphore, oneshot},
    time::Instant as Deadline,
};
use webview2_com::{
    CapturePreviewCompletedHandler,
    Microsoft::Web::WebView2::Win32::COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG,
};
use windows::Win32::{
    Foundation::RECT,
    System::Com::{IStream, STREAM_SEEK_END, STREAM_SEEK_SET},
    UI::{
        Shell::SHCreateMemStream,
        WindowsAndMessaging::{IsIconic, IsWindowVisible},
    },
};

use crate::windows_taskbar_dwm::{self, Frame};

const DEBOUNCE: Duration = Duration::from_millis(40);
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_PNG_BYTES: u64 = 32 * 1024 * 1024;
const MAX_PIXELS: u64 = 16 * 1024 * 1024;

// Only the main window schedules captures. A burst keeps just its latest
// deadline, and one permit represents the actual outstanding COM capture.
static QUEUE: Mutex<RefreshQueue> = Mutex::new(RefreshQueue {
    due: None,
    running: false,
});
static CAPTURE_SLOT: Semaphore = Semaphore::const_new(1);

struct RefreshQueue {
    due: Option<Deadline>,
    running: bool,
}

pub(crate) fn refresh(window: WebviewWindow) {
    if window.label() != "main"
        || !window.hwnd().is_ok_and(|hwnd| unsafe {
            IsIconic(hwnd).as_bool() && IsWindowVisible(hwnd).as_bool()
        })
    {
        return;
    }
    let mut queue = QUEUE.lock().unwrap_or_else(PoisonError::into_inner);
    queue.due = Some(Deadline::now() + DEBOUNCE);
    if queue.running {
        return;
    }
    queue.running = true;
    drop(queue);
    tauri::async_runtime::spawn(async move {
        while next_refresh().await {
            if let Err(error) = refresh_frame(&window).await {
                log::debug!("could not refresh Windows taskbar preview: {error}");
                #[cfg(feature = "ui-tests")]
                crate::ui_tests::preview_diagnostic_record(
                    "taskbar-preview-error",
                    serde_json::json!({"error": error}),
                );
            }
        }
    });
}

async fn next_refresh() -> bool {
    loop {
        let due = {
            let mut queue = QUEUE.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(due) = queue.due else {
                queue.running = false;
                return false;
            };
            if due <= Deadline::now() {
                queue.due = None;
                return true;
            }
            due
        };
        tokio::time::sleep_until(due).await;
    }
}

async fn refresh_frame(window: &WebviewWindow) -> Result<(), String> {
    // A timed-out COM request may still own the slot. A later history change
    // can wait briefly for recovery without queuing another native capture.
    let Ok(Ok(permit)) = tokio::time::timeout(CAPTURE_TIMEOUT, CAPTURE_SLOT.acquire()).await else {
        return Ok(());
    };
    let (send_start, start) = oneshot::channel();
    let (send_capture, capture) = oneshot::channel();
    let capture_window = window.clone();
    window
        .with_webview(move |platform| {
            let Some(epoch) = capture_window
                .hwnd()
                .ok()
                .and_then(windows_taskbar_dwm::minimized_epoch)
            else {
                let _ = send_start.send(None);
                return;
            };

            #[cfg(feature = "ui-tests")]
            crate::ui_tests::preview_diagnostic_record(
                "taskbar-preview-capture-started",
                serde_json::json!({}),
            );
            let started = Instant::now();
            if send_start.send(Some((epoch, started))).is_err() {
                return;
            }
            capture_png(platform, move |result| {
                // CapturePreview cannot be cancelled. Only a real completion
                // (or COM dropping its handler) releases the slot.
                let _permit = permit;
                let _ = send_capture.send((Instant::now(), result));
            });
        })
        .map_err(|error| error.to_string())?;

    // Time only the native request. A busy UI thread may delay dispatch.
    let Some((epoch, started)) = start.await.map_err(|error| error.to_string())? else {
        return Ok(());
    };
    let result = publish_frame(window, epoch, started, capture).await;
    if result.is_err() {
        let fallback_window = window.clone();
        let _ = window.run_on_main_thread(move || {
            if let Ok(hwnd) = fallback_window.hwnd() {
                windows_taskbar_dwm::use_system_preview(hwnd, epoch);
            }
        });
    }
    result
}

async fn publish_frame(
    window: &WebviewWindow,
    epoch: u64,
    started: Instant,
    capture: oneshot::Receiver<(Instant, Result<Vec<u8>, String>)>,
) -> Result<(), String> {
    let due = Deadline::from_std(started) + CAPTURE_TIMEOUT;
    let (finished, bytes) = tokio::time::timeout_at(due, capture)
        .await
        .map_err(|_| "WebView2 taskbar snapshot timed out")?
        .map_err(|error| error.to_string())?;
    let bytes = bytes?;
    let frame = tauri::async_runtime::spawn_blocking(move || decode_frame(bytes))
        .await
        .map_err(|error| error.to_string())??;
    #[cfg(feature = "ui-tests")]
    let (width, height) = (frame.width, frame.height);

    let (send_publish, published) = oneshot::channel();
    let publish_window = window.clone();
    window
        .run_on_main_thread(move || {
            let pending = QUEUE
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .due
                .is_some();
            let result = publish_window
                .hwnd()
                .ok()
                .filter(|hwnd| {
                    !pending && windows_taskbar_dwm::minimized_epoch(*hwnd) == Some(epoch)
                })
                .map_or(Ok(false), |hwnd| windows_taskbar_dwm::update(hwnd, frame));
            let _ = send_publish.send(result);
        })
        .map_err(|error| error.to_string())?;
    let accepted = published
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
    if accepted {
        let capture_elapsed = finished.duration_since(started);
        let total_elapsed = started.elapsed();
        log::debug!(
            "updated Windows taskbar preview in {total_elapsed:?} (WebView2 capture {capture_elapsed:?})"
        );
        #[cfg(feature = "ui-tests")]
        crate::ui_tests::preview_diagnostic_record(
            "taskbar-preview-published",
            serde_json::json!({
                "elapsedMs": total_elapsed.as_millis(),
                "captureMs": capture_elapsed.as_millis(),
                "width": width,
                "height": height,
            }),
        );
    }
    Ok(())
}

/// Request a PNG on the WebView2 COM thread and complete only once, including
/// when the runtime rejects the request synchronously.
pub(crate) fn capture_png(
    platform: PlatformWebview,
    complete: impl FnOnce(Result<Vec<u8>, String>) + 'static,
) {
    let complete = Rc::new(Cell::new(Some(complete)));
    let finish = move |result| {
        if let Some(complete) = complete.take() {
            complete(result);
        }
    };
    if let Err(error) = request_png(platform, finish.clone()) {
        finish(Err(error));
    }
}

fn request_png(
    platform: PlatformWebview,
    complete: impl FnOnce(Result<Vec<u8>, String>) + 'static,
) -> Result<(), String> {
    let controller = platform.controller();
    let mut bounds = RECT::default();
    // with_webview provides the controller on its COM apartment. Bounds stay
    // at the last viewport size while the native window is minimized.
    unsafe { controller.Bounds(&mut bounds) }.map_err(|error| error.to_string())?;
    let width = bounds.right.saturating_sub(bounds.left);
    let height = bounds.bottom.saturating_sub(bounds.top);
    if width <= 0 || height <= 0 || width as u64 * height as u64 > MAX_PIXELS {
        return Err(format!("unsupported preview viewport: {width} × {height}"));
    }

    let webview = unsafe { controller.CoreWebView2() }.map_err(|error| error.to_string())?;
    let stream =
        unsafe { SHCreateMemStream(None) }.ok_or("could not create WebView2 capture stream")?;
    let completed_stream = stream.clone();
    let completed = CapturePreviewCompletedHandler::create(Box::new(move |status| {
        complete(
            status
                .map_err(|error| error.to_string())
                .and_then(|()| read_png(&completed_stream)),
        );
        Ok(())
    }));
    unsafe {
        webview.CapturePreview(
            COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG,
            &stream,
            &completed,
        )
    }
    .map_err(|error| error.to_string())
}

fn read_png(stream: &IStream) -> Result<Vec<u8>, String> {
    let mut length = 0;
    unsafe { stream.Seek(0, STREAM_SEEK_END, Some(&mut length)) }
        .map_err(|error| error.to_string())?;
    if !(8..=MAX_PNG_BYTES).contains(&length) {
        return Err(format!("unsupported WebView2 capture length: {length}"));
    }
    let mut png = vec![0; length as usize];
    let mut read = 0;
    // The allocated buffer holds the entire validated stream length, and the
    // stream belongs to the current completion callback's COM apartment.
    unsafe {
        stream
            .Seek(0, STREAM_SEEK_SET, None)
            .map_err(|error| error.to_string())?;
        stream.Read(png.as_mut_ptr().cast(), length as u32, Some(&mut read))
    }
    .ok()
    .map_err(|error| error.to_string())?;
    if u64::from(read) != length || !png.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err("WebView2 capture was incomplete".into());
    }
    Ok(png)
}

fn decode_frame(png: Vec<u8>) -> Result<Frame, String> {
    let mut decoder = Decoder::new(Cursor::new(png));
    decoder.set_transformations(Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().map_err(|error| error.to_string())?;
    let (width, height) = reader.info().size();
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(format!("unsupported preview image: {width} × {height}"));
    }
    let mut pixels = vec![
        0;
        reader
            .output_buffer_size()
            .ok_or("invalid preview pixel length")?
    ];
    let output = reader
        .next_frame(&mut pixels)
        .map_err(|error| error.to_string())?;
    pixels.truncate(output.buffer_size());
    let bgra = match output.color_type {
        ColorType::Rgba => {
            for pixel in pixels.as_chunks_mut::<4>().0 {
                if pixel[3] == 255 {
                    pixel.swap(0, 2);
                } else {
                    *pixel = premultiplied_bgra(*pixel);
                }
            }
            pixels
        }
        ColorType::Rgb => pixels
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|&[red, green, blue]| [blue, green, red, 255])
            .collect(),
        ColorType::Grayscale => pixels
            .into_iter()
            .flat_map(|gray| [gray, gray, gray, 255])
            .collect(),
        ColorType::GrayscaleAlpha => pixels
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|&[gray, alpha]| premultiplied_bgra([gray, gray, gray, alpha]))
            .collect(),
        ColorType::Indexed => return Err("preview contained unexpanded indexed colors".into()),
    };
    Ok(Frame {
        width: output.width,
        height: output.height,
        bgra,
    })
}

fn premultiplied_bgra([red, green, blue, alpha]: [u8; 4]) -> [u8; 4] {
    let multiply = |value| ((u16::from(value) * u16::from(alpha) + 127) / 255) as u8;
    [multiply(blue), multiply(green), multiply(red), alpha]
}
