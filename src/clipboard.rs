//! Native clipboard watcher + safe paste-back helper for Windows.

use std::io::Cursor;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use arboard::{Clipboard, ImageData};
use crossbeam_channel::Sender;
use image::{DynamicImage, ImageFormat, RgbaImage};

use crate::config::AppConfig;
use crate::privacy;

pub enum ClipboardEvent {
    Text {
        text: String,
        source_app: Option<String>,
    },
    Image {
        png_bytes: Vec<u8>,
        width: u32,
        height: u32,
        source_app: Option<String>,
    },
}

pub fn spawn_watcher(
    tx: Sender<ClipboardEvent>,
    config: AppConfig,
    ignore_next: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    excluded_apps: Arc<Mutex<Vec<String>>>,
    running: Arc<AtomicBool>,
) {
    thread::spawn(move || {
        let mut last_seq: u32 = current_clipboard_seq();
        let mut clipboard = match Clipboard::new() {
            Ok(cb) => cb,
            Err(e) => {
                log::error!("Failed to initialize clipboard reader: {e}");
                return;
            }
        };

        while running.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(160));
            let seq = current_clipboard_seq();
            if seq == last_seq {
                continue;
            }
            last_seq = seq;

            if paused.load(Ordering::Relaxed) {
                continue;
            }

            if ignore_next.swap(false, Ordering::SeqCst) {
                continue;
            }

            // Inspect privacy hints & owner app before reading contents
            let (is_private, source_app) = inspect_clipboard_privacy();
            if is_private {
                log::info!("Skipped private clipboard item (privacy format set).");
                continue;
            }
            let excluded_snapshot = excluded_apps
                .lock()
                .map(|g| g.clone())
                .unwrap_or_else(|_| config.excluded_apps.clone());
            if privacy::is_excluded_app(source_app.as_deref(), &excluded_snapshot) {
                log::info!("Skipped clipboard item from excluded app: {source_app:?}");
                continue;
            }

            // Try text first
            if let Ok(text) = clipboard.get_text() {
                if !text.trim().is_empty() && text.len() <= config.max_text_bytes {
                    let _ = tx.send(ClipboardEvent::Text { text, source_app });
                }
                continue;
            }

            // Otherwise check for image / screenshot
            if let Ok(img) = clipboard.get_image() {
                if let Some(png_bytes) = encode_image_to_png(&img) {
                    if png_bytes.len() <= config.max_image_bytes {
                        let _ = tx.send(ClipboardEvent::Image {
                            png_bytes,
                            width: img.width as u32,
                            height: img.height as u32,
                            source_app,
                        });
                    }
                }
            }
        }
    });
}

fn encode_image_to_png(img: &ImageData<'_>) -> Option<Vec<u8>> {
    let rgba = RgbaImage::from_raw(img.width as u32, img.height as u32, img.bytes.to_vec())?;
    let dyn_img = DynamicImage::ImageRgba8(rgba);
    let mut out = Vec::new();
    dyn_img
        .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
        .ok()?;
    Some(out)
}

#[cfg(windows)]
fn current_clipboard_seq() -> u32 {
    unsafe { windows::Win32::System::DataExchange::GetClipboardSequenceNumber() }
}

#[cfg(not(windows))]
fn current_clipboard_seq() -> u32 {
    0
}

#[cfg(windows)]
fn inspect_clipboard_privacy() -> (bool, Option<String>) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::DataExchange::{CloseClipboard, OpenClipboard};

    let source_app = privacy::win::clipboard_owner_exe_name();
    unsafe {
        if OpenClipboard(HWND(std::ptr::null_mut())).is_err() {
            return (false, source_app);
        }
        let private = privacy::win::is_clipboard_marked_private();
        let _ = CloseClipboard();
        (private, source_app)
    }
}

#[cfg(not(windows))]
fn inspect_clipboard_privacy() -> (bool, Option<String>) {
    (false, None)
}

/// Write text to clipboard without triggering AmberClip's own watcher.
pub fn write_text(text: &str, ignore_next: &AtomicBool) -> Result<(), String> {
    ignore_next.store(true, Ordering::SeqCst);
    let mut cb = Clipboard::new().map_err(|e| format!("Clipboard open failed: {e}"))?;
    cb.set_text(text.to_owned())
        .map_err(|e| {
            ignore_next.store(false, Ordering::SeqCst);
            format!("Clipboard write text failed: {e}")
        })
}

/// Write a PNG file back to the clipboard as an RGBA bitmap without self-capturing.
pub fn write_image_from_path(path: &std::path::Path, ignore_next: &AtomicBool) -> Result<(), String> {
    let img = image::open(path)
        .map_err(|e| format!("Failed to decode image for clipboard: {e}"))?
        .to_rgba8();
    let (width, height) = img.dimensions();
    let data = ImageData {
        width: width as usize,
        height: height as usize,
        bytes: std::borrow::Cow::Owned(img.into_raw()),
    };
    ignore_next.store(true, Ordering::SeqCst);
    let mut cb = Clipboard::new().map_err(|e| format!("Clipboard open failed: {e}"))?;
    cb.set_image(data).map_err(|e| {
        ignore_next.store(false, Ordering::SeqCst);
        format!("Clipboard write image failed: {e}")
    })
}

/// Simulate Ctrl+V into the currently focused window (called after restoring focus).
#[cfg(windows)]
pub fn send_ctrl_v() {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, VK_CONTROL, VK_V,
    };

    let make_key = |vk, flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };

    let inputs = [
        make_key(VK_CONTROL, Default::default()),
        make_key(VK_V, Default::default()),
        make_key(VK_V, KEYEVENTF_KEYUP),
        make_key(VK_CONTROL, KEYEVENTF_KEYUP),
    ];

    unsafe {
        let _ = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

#[cfg(not(windows))]
pub fn send_ctrl_v() {}

#[cfg(windows)]
pub fn capture_foreground_hwnd() -> isize {
    unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow().0 as isize }
}

#[cfg(not(windows))]
pub fn capture_foreground_hwnd() -> isize {
    0
}

#[cfg(windows)]
pub fn restore_foreground_hwnd(hwnd_raw: isize) {
    if hwnd_raw == 0 {
        return;
    }
    unsafe {
        let hwnd = windows::Win32::Foundation::HWND(hwnd_raw as *mut _);
        let _ = windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow(hwnd);
    }
}

#[cfg(not(windows))]
pub fn restore_foreground_hwnd(_hwnd_raw: isize) {}

/// Wait briefly for modifier keys (Alt/Ctrl/Shift) from a global hotkey to be released,
/// and clear any logically stuck Alt/Ctrl state so Windows scrolling never locks up.
#[cfg(windows)]
pub fn release_stuck_modifiers(wait_for_physical: bool) {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
        VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_RCONTROL, VK_RMENU, VK_RSHIFT,
    };

    let keys = [
        VK_LMENU,
        VK_RMENU,
        VK_LCONTROL,
        VK_RCONTROL,
        VK_LSHIFT,
        VK_RSHIFT,
    ];

    unsafe {
        if wait_for_physical {
            for _ in 0..12 {
                let any_down = keys
                    .iter()
                    .any(|vk| (GetAsyncKeyState(vk.0 as i32) as u16) & 0x8000 != 0);
                if !any_down {
                    return;
                }
                thread::sleep(Duration::from_millis(10));
            }
        }

        let mut inputs = Vec::new();
        for vk in keys {
            if (GetAsyncKeyState(vk.0 as i32) as u16) & 0x8000 != 0 {
                inputs.push(INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: vk,
                            wScan: 0,
                            dwFlags: KEYEVENTF_KEYUP,
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    },
                });
            }
        }
        if !inputs.is_empty() {
            let _ = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
        }
    }
}

#[cfg(not(windows))]
pub fn release_stuck_modifiers(_wait_for_physical: bool) {}
