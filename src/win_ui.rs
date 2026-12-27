//! Pure native Win32 UI for Klipvoy (zero eframe/winit/OpenGL).
//! Guarantees 0.0% idle CPU when hidden, zero ghost surfaces / scroll-lock bugs,
//! native Windows 11 rounded corners, native Dark/Light theme, native click-outside
//! (`WM_ACTIVATE`), native Persian/Arabic RTL shaping via Uniscribe, and tiny RAM footprint.

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use chrono::{DateTime, Local, Utc};
use crossbeam_channel::Receiver;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
    CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect, IntersectClipRect,
    InvalidateRect, MonitorFromPoint, RestoreDC, RoundRect, SaveDC, SelectObject, SetBkMode,
    SetMapMode, SetStretchBltMode, SetTextColor, SetViewportExtEx, SetWindowExtEx, StretchDIBits,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, DRAW_TEXT_FORMAT, DT_CENTER,
    DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK, HBRUSH, HDC,
    HFONT, HGDIOBJ, HPEN, MM_ANISOTROPIC, MONITOR_DEFAULTTONEAREST, PAINTSTRUCT, PS_SOLID,
    SRCCOPY, STRETCH_HALFTONE, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::UI::Controls::EM_SETCUEBANNER;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SetFocus, VK_CONTROL, VK_DELETE, VK_DOWN, VK_ESCAPE, VK_LBUTTON, VK_MENU,
    VK_RETURN, VK_SHIFT, VK_UP,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconFromResourceEx, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, GetClientRect, GetCursorPos,
    GetMessageW, GetWindowTextLengthW, GetWindowTextW, LoadCursorW,
    PostMessageW, PostQuitMessage, RegisterClassW, SendMessageW,
    SetForegroundWindow, SetWindowPos, SetWindowTextW, ShowWindow, TrackPopupMenu,
    TranslateMessage, CREATESTRUCTW, CW_USEDEFAULT, EN_CHANGE, ES_AUTOHSCROLL,
    HWND_TOPMOST, IDC_ARROW, LR_DEFAULTCOLOR, MF_CHECKED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED,
    MSG, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE, SW_SHOW, TPM_BOTTOMALIGN,
    TPM_RIGHTALIGN, TPM_RETURNCMD, WM_ACTIVATE, WM_APP, WM_CLOSE, WM_COMMAND, WM_CREATE,
    WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT,
    WM_RBUTTONUP, WM_SETTINGCHANGE, WM_SIZE, WNDCLASSW, WS_CHILD, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_POPUP, WS_THICKFRAME, WS_VISIBLE,
};

use crate::clipboard::{
    capture_foreground_hwnd, restore_foreground_hwnd, send_ctrl_v, write_image_from_path,
    write_text,
};
use crate::config::{
    is_launch_at_startup_enabled, set_launch_at_startup, windows_prefers_dark_mode, AppConfig,
    AppPaths, HotkeySpec, ThemeMode, GITHUB_RELEASES_URL,
};
use crate::hotkey::HotkeyController;
use crate::models::{ClipCategory, ClipEntry, ClipKind, SearchFilter};
use crate::storage::Storage;

const WM_APP_TOGGLE: u32 = WM_APP + 1;
const WM_APP_DIRTY: u32 = WM_APP + 2;
const WM_APP_TRAY: u32 = WM_APP + 3;
const WM_APP_SHOW_FORCE: u32 = WM_APP + 4;

const ID_SEARCH_EDIT: isize = 1001;
const ID_TRAY_OPEN: usize = 2001;
const ID_TRAY_PAUSE: usize = 2002;
const ID_TRAY_CLEAR: usize = 2003;
const ID_TRAY_QUIT: usize = 2004;

const WIN_W: i32 = 840;
const WIN_H: i32 = 540;
const HEADER_H: i32 = 52;
const FILTER_H: i32 = 42;
const FOOTER_H: i32 = 34;
const CARD_H: i32 = 58;
const CARD_GAP: i32 = 6;
const MAX_THUMBS: usize = 24;
const MAX_PREVIEWS: usize = 4;

// Helper macro to make Win32 COLORREF (0x00BBGGRR) from RGB
#[inline]
const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF((r as u32) | ((g as u32) << 8) | ((b as u32) << 16))
}

#[derive(Clone, Copy)]
struct Palette {
    dark: bool,
    bg_window: COLORREF,
    bg_panel: COLORREF,
    bg_card: COLORREF,
    bg_card_hover: COLORREF,
    bg_card_selected: COLORREF,
    bg_keycap: COLORREF,
    border_window: COLORREF,
    border_subtle: COLORREF,
    accent: COLORREF,
    accent_soft: COLORREF,
    on_accent: COLORREF,
    text_primary: COLORREF,
    text_secondary: COLORREF,
    text_muted: COLORREF,
    cat_url: COLORREF,
    cat_url_bg: COLORREF,
    cat_code: COLORREF,
    cat_code_bg: COLORREF,
    cat_txt_bg: COLORREF,
    danger_fg: COLORREF,
    danger_bg: COLORREF,
    danger_border: COLORREF,
}

impl Palette {
    fn dark() -> Self {
        Self {
            dark: true,
            bg_window: rgb(16, 18, 24),
            bg_panel: rgb(20, 22, 30),
            bg_card: rgb(26, 29, 39),
            bg_card_hover: rgb(33, 37, 50),
            bg_card_selected: rgb(36, 38, 64),
            bg_keycap: rgb(31, 34, 46),
            border_window: rgb(48, 52, 68),
            border_subtle: rgb(36, 40, 54),
            accent: rgb(99, 102, 241),
            accent_soft: rgb(165, 169, 252),
            on_accent: rgb(255, 255, 255),
            text_primary: rgb(238, 240, 248),
            text_secondary: rgb(176, 182, 200),
            text_muted: rgb(122, 130, 152),
            cat_url: rgb(96, 165, 250),
            cat_url_bg: rgb(23, 37, 58),
            cat_code: rgb(52, 211, 153),
            cat_code_bg: rgb(20, 42, 36),
            cat_txt_bg: rgb(33, 37, 50),
            danger_fg: rgb(248, 113, 113),
            danger_bg: rgb(48, 22, 26),
            danger_border: rgb(138, 48, 56),
        }
    }

    fn light() -> Self {
        Self {
            dark: false,
            bg_window: rgb(246, 247, 251),
            bg_panel: rgb(239, 241, 247),
            bg_card: rgb(255, 255, 255),
            bg_card_hover: rgb(236, 239, 248),
            bg_card_selected: rgb(232, 234, 253),
            bg_keycap: rgb(230, 233, 242),
            border_window: rgb(210, 215, 228),
            border_subtle: rgb(224, 228, 238),
            accent: rgb(79, 70, 229),
            accent_soft: rgb(67, 56, 202),
            on_accent: rgb(255, 255, 255),
            text_primary: rgb(22, 26, 36),
            text_secondary: rgb(68, 76, 96),
            text_muted: rgb(112, 120, 140),
            cat_url: rgb(37, 99, 235),
            cat_url_bg: rgb(224, 236, 255),
            cat_code: rgb(5, 150, 105),
            cat_code_bg: rgb(220, 248, 236),
            cat_txt_bg: rgb(236, 239, 248),
            danger_fg: rgb(220, 38, 38),
            danger_bg: rgb(254, 238, 238),
            danger_border: rgb(242, 162, 162),
        }
    }
}

struct CachedBitmap {
    width: i32,
    height: i32,
    /// Top-down BGRA pixels ready for `StretchDIBits`.
    bgra: Vec<u8>,
}

#[derive(Clone)]
enum HitAction {
    Close,
    SettingsToggle,
    Filter(SearchFilter),
    Card(usize),
    Paste,
    Copy,
    CopyOcr,
    Pin,
    Delete,
    // Settings actions
    Theme(ThemeMode),
    HotkeyPreset(HotkeySpec),
    ToggleStartup,
    ToggleSingleClickPaste,
    TogglePause,
    ToggleOcr,
    Retention(Option<u32>),
    ClearSince(i64),
    ClearAllUnpinned,
    OpenFolder,
    CheckUpdates,
}

struct HitBox {
    rect: RECT,
    action: HitAction,
}

enum PendingWinAction {
    Show { hwnd: HWND, search_hwnd: HWND },
    Hide { hwnd: HWND, restore_hwnd: isize },
}

struct AppState {
    hwnd: HWND,
    search_hwnd: HWND,
    search_brush: HBRUSH,
    pending_action: Option<PendingWinAction>,
    tray_icon_handle: windows::Win32::UI::WindowsAndMessaging::HICON,
    logo_bmp: Option<CachedBitmap>,
    pin_rgba: Option<(i32, i32, Vec<u8>)>,

    font_title: HFONT,
    font_body: HFONT,
    font_mono: HFONT,
    font_meta: HFONT,
    font_badge: HFONT,
    font_btn: HFONT,
    font_close: HFONT,

    storage: Arc<Mutex<Storage>>,
    paths: AppPaths,
    config: AppConfig,
    hotkey_controller: HotkeyController,
    ignore_next_clipboard: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    ocr_enabled: Arc<AtomicBool>,
    running: Arc<AtomicBool>,

    palette: Palette,
    visible: bool,
    show_settings: bool,
    query: String,
    filter: SearchFilter,
    entries: Vec<ClipEntry>,
    selected_idx: usize,
    total_count: usize,
    storage_bytes: u64,
    list_scroll: i32,
    settings_scroll: i32,
    previous_hwnd: isize,
    shown_at: Instant,
    status_msg: Option<(String, Instant)>,
    launch_at_startup: bool,

    thumbs: HashMap<i64, CachedBitmap>,
    thumb_order: VecDeque<i64>,
    previews: HashMap<i64, CachedBitmap>,
    preview_order: VecDeque<i64>,
    hit_boxes: Vec<HitBox>,
}

// SAFETY: All Win32 handles stored in AppState are exclusively accessed on the main UI thread.
unsafe impl Send for AppState {}

static APP_STATE: OnceLock<Mutex<AppState>> = OnceLock::new();

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn pt_in_rect(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x <= r.right && y >= r.top && y <= r.bottom
}

fn make_font(height: i32, weight: i32, face: &str) -> HFONT {
    unsafe {
        let name = wide(face);
        CreateFontW(
            height,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            1, // DEFAULT_CHARSET
            0,
            0,
            5, // CLEARTYPE_QUALITY
            0,
            PCWSTR(name.as_ptr()),
        )
    }
}

fn rgba_to_bgra(rgba: &[u8]) -> Vec<u8> {
    let mut bgra = rgba.to_vec();
    for px in bgra.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    bgra
}

fn enable_dpi_awareness() {
    // Enable Per-Monitor V2 DPI awareness dynamically so Windows stops bitmap-blurring our UI
    // on 125% / 150% / 200% displays (zero extra crate features needed).
    unsafe {
        let user32 = wide("user32.dll");
        if let Ok(hmod) = GetModuleHandleW(PCWSTR(user32.as_ptr())) {
            if let Some(proc_fn) =
                GetProcAddress(hmod, windows::core::s!("SetProcessDpiAwarenessContext"))
            {
                let func: extern "system" fn(isize) -> i32 = std::mem::transmute(proc_fn);
                // DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2 = -4isize
                let _ = func(-4);
                return;
            }
            if let Some(proc_fn) = GetProcAddress(hmod, windows::core::s!("SetProcessDPIAware")) {
                let func: extern "system" fn() -> i32 = std::mem::transmute(proc_fn);
                let _ = func();
            }
        }
    }
}

fn window_dpi(hwnd: HWND) -> i32 {
    unsafe {
        let user32 = wide("user32.dll");
        if let Ok(hmod) = GetModuleHandleW(PCWSTR(user32.as_ptr())) {
            if !hwnd.0.is_null() {
                if let Some(proc_fn) = GetProcAddress(hmod, windows::core::s!("GetDpiForWindow")) {
                    let func: extern "system" fn(HWND) -> u32 = std::mem::transmute(proc_fn);
                    let dpi = func(hwnd) as i32;
                    if dpi >= 72 {
                        return dpi;
                    }
                }
            }
            if let Some(proc_fn) = GetProcAddress(hmod, windows::core::s!("GetDpiForSystem")) {
                let func: extern "system" fn() -> u32 = std::mem::transmute(proc_fn);
                let dpi = func() as i32;
                if dpi >= 72 {
                    return dpi;
                }
            }
        }
    }
    96
}

#[inline]
fn scale_px(px: i32, dpi: i32) -> i32 {
    (px * dpi + 48) / 96
}

#[inline]
fn unscale_px(px: i32, dpi: i32) -> i32 {
    (px * 96 + dpi / 2) / dpi.max(1)
}

fn load_logo_bitmap() -> Option<CachedBitmap> {
    let bytes = include_bytes!("../assets/klipvoy.png");
    let img = image::load_from_memory(bytes)
        .ok()?
        .resize_exact(64, 64, image::imageops::FilterType::Lanczos3)
        .to_rgba8();
    let (w, h) = img.dimensions();
    Some(CachedBitmap {
        width: w as i32,
        height: h as i32,
        bgra: rgba_to_bgra(img.as_raw()),
    })
}

fn load_pin_rgba() -> Option<(i32, i32, Vec<u8>)> {
    let bytes = include_bytes!("../assets/pin.png");
    let img = image::load_from_memory(bytes).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    Some((w as i32, h as i32, img.into_raw()))
}

fn draw_rgba_on_bg(
    hdc: HDC,
    w: i32,
    h: i32,
    rgba: &[u8],
    bg: COLORREF,
    x: i32,
    y: i32,
    dw: i32,
    dh: i32,
) {
    let bg_r = (bg.0 & 0xFF) as f32;
    let bg_g = ((bg.0 >> 8) & 0xFF) as f32;
    let bg_b = ((bg.0 >> 16) & 0xFF) as f32;
    let mut bgra = Vec::with_capacity(rgba.len());
    for px in rgba.chunks_exact(4) {
        let a = px[3] as f32 / 255.0;
        let r = (px[0] as f32 * a + bg_r * (1.0 - a)).round().clamp(0.0, 255.0) as u8;
        let g = (px[1] as f32 * a + bg_g * (1.0 - a)).round().clamp(0.0, 255.0) as u8;
        let b = (px[2] as f32 * a + bg_b * (1.0 - a)).round().clamp(0.0, 255.0) as u8;
        bgra.push(b);
        bgra.push(g);
        bgra.push(r);
        bgra.push(255);
    }
    let bmp = CachedBitmap {
        width: w,
        height: h,
        bgra,
    };
    draw_cached_bitmap(hdc, &bmp, x, y, dw, dh);
}

fn draw_cached_bitmap(hdc: HDC, bmp: &CachedBitmap, x: i32, y: i32, w: i32, h: i32) {
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: bmp.width,
            biHeight: -bmp.height, // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    unsafe {
        let _ = SetStretchBltMode(hdc, STRETCH_HALFTONE);
        let _ = StretchDIBits(
            hdc,
            x,
            y,
            w,
            h,
            0,
            0,
            bmp.width,
            bmp.height,
            Some(bmp.bgra.as_ptr() as *const _),
            &bmi,
            DIB_RGB_COLORS,
            SRCCOPY,
        );
    }
}

fn draw_round_rect(hdc: HDC, r: RECT, radius: i32, fill: COLORREF, border: Option<COLORREF>) {
    unsafe {
        let brush = CreateSolidBrush(fill);
        let pen: HPEN = match border {
            Some(bc) => CreatePen(PS_SOLID, 1, bc),
            None => CreatePen(PS_SOLID, 1, fill),
        };
        let old_b = SelectObject(hdc, HGDIOBJ(brush.0));
        let old_p = SelectObject(hdc, HGDIOBJ(pen.0));
        let _ = RoundRect(hdc, r.left, r.top, r.right, r.bottom, radius * 2, radius * 2);
        SelectObject(hdc, old_b);
        SelectObject(hdc, old_p);
        let _ = DeleteObject(HGDIOBJ(brush.0));
        let _ = DeleteObject(HGDIOBJ(pen.0));
    }
}

fn fill_rect(hdc: HDC, r: RECT, color: COLORREF) {
    unsafe {
        let brush = CreateSolidBrush(color);
        let _ = FillRect(hdc, &r, brush);
        let _ = DeleteObject(HGDIOBJ(brush.0));
    }
}

fn draw_text(
    hdc: HDC,
    text: &str,
    r: RECT,
    color: COLORREF,
    font: HFONT,
    flags: DRAW_TEXT_FORMAT,
) {
    unsafe {
        let mut rect = r;
        let old_f = SelectObject(hdc, HGDIOBJ(font.0));
        let _ = SetTextColor(hdc, color);
        let _ = SetBkMode(hdc, TRANSPARENT);
        let mut wbuf: Vec<u16> = text.encode_utf16().collect();
        if !wbuf.is_empty() {
            DrawTextW(hdc, &mut wbuf, &mut rect, flags);
        }
        SelectObject(hdc, old_f);
    }
}

fn compute_palette(mode: ThemeMode) -> Palette {
    let dark = match mode {
        ThemeMode::System => windows_prefers_dark_mode(),
        ThemeMode::Dark => true,
        ThemeMode::Light => false,
    };
    if dark {
        Palette::dark()
    } else {
        Palette::light()
    }
}

fn apply_dwm_chrome(hwnd: HWND, dark: bool) {
    unsafe {
        let dark_val: i32 = if dark { 1 } else { 0 };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark_val as *const _ as *const _,
            std::mem::size_of::<i32>() as u32,
        );
        let round: i32 = 2; // DWMWCP_ROUND
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &round as *const _ as *const _,
            std::mem::size_of::<i32>() as u32,
        );
    }
}

fn create_tray_icon_handle() -> windows::Win32::UI::WindowsAndMessaging::HICON {
    let bytes = include_bytes!("../assets/klipvoy.png");
    if let Ok(img) = image::load_from_memory(bytes) {
        let small = img
            .resize_exact(32, 32, image::imageops::FilterType::Lanczos3)
            .to_rgba8();
        let (w, h) = small.dimensions();
        let bgra = rgba_to_bgra(small.as_raw());
        // Build a minimal BITMAPINFOHEADER + XOR BGRA + AND mask (all 0) resource for CreateIconFromResourceEx
        let mut res = Vec::with_capacity(40 + bgra.len() + ((w * h) / 8) as usize);
        let hdr = BITMAPINFOHEADER {
            biSize: 40,
            biWidth: w as i32,
            biHeight: (h * 2) as i32, // XOR + AND
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        };
        let hdr_bytes = unsafe {
            std::slice::from_raw_parts(&hdr as *const _ as *const u8, std::mem::size_of::<BITMAPINFOHEADER>())
        };
        res.extend_from_slice(hdr_bytes);
        // Bottom-up rows for icon bitmap resource
        let stride = (w * 4) as usize;
        for y in (0..h as usize).rev() {
            res.extend_from_slice(&bgra[y * stride..(y + 1) * stride]);
        }
        res.resize(res.len() + ((w * h) / 8) as usize, 0);
        unsafe {
            if let Ok(icon) = CreateIconFromResourceEx(&res, true, 0x00030000, w as i32, h as i32, LR_DEFAULTCOLOR) {
                return icon;
            }
        }
    }
    windows::Win32::UI::WindowsAndMessaging::HICON::default()
}

fn add_tray_icon(hwnd: HWND, icon: windows::Win32::UI::WindowsAndMessaging::HICON) {
    let mut nid = NOTIFYICONDATAW::default();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = WM_APP_TRAY;
    nid.hIcon = icon;
    let tip = wide("Klipvoy — Local Clipboard Memory");
    for (i, ch) in tip.iter().take(nid.szTip.len()).enumerate() {
        nid.szTip[i] = *ch;
    }
    unsafe {
        let _ = Shell_NotifyIconW(NIM_ADD, &nid);
    }
}

fn remove_tray_icon(hwnd: HWND) {
    let mut nid = NOTIFYICONDATAW::default();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
    }
}

fn center_on_cursor_monitor(hwnd: HWND) {
    unsafe {
        let dpi = window_dpi(hwnd);
        let win_w = scale_px(WIN_W, dpi);
        let win_h = scale_px(WIN_H, dpi);
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi = windows::Win32::Graphics::Gdi::MONITORINFO {
            cbSize: std::mem::size_of::<windows::Win32::Graphics::Gdi::MONITORINFO>() as u32,
            ..Default::default()
        };
        if windows::Win32::Graphics::Gdi::GetMonitorInfoW(mon, &mut mi).as_bool() {
            let work = mi.rcWork;
            let x = work.left + ((work.right - work.left) - win_w) / 2;
            let y = work.top + ((work.bottom - work.top) - win_h) / 2;
            let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, win_w, win_h, SWP_SHOWWINDOW);
        } else {
            let _ = SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOSIZE | SWP_SHOWWINDOW);
        }
    }
}

fn open_in_shell(target: &str) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let _ = std::process::Command::new("cmd")
        .args(["/C", "start", "", target])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
}

fn touch_lru(order: &mut VecDeque<i64>, id: i64) {
    order.retain(|x| *x != id);
    order.push_back(id);
}

fn format_relative_time(timestamp_ms: i64) -> String {
    let now = Utc::now().timestamp_millis();
    let secs = ((now - timestamp_ms) / 1000).max(0);
    if secs < 15 {
        return "just now".to_string();
    }
    if secs < 60 {
        return format!("{secs}s ago");
    }
    let mins = secs / 60;
    if mins < 60 {
        return format!("{mins}m ago");
    }
    let hours = mins / 60;
    if hours < 24 {
        return format!("{hours}h ago");
    }
    DateTime::from_timestamp_millis(timestamp_ms)
        .map(|dt| dt.with_timezone(&Local).format("%b %d").to_string())
        .unwrap_or_else(|| "earlier".to_string())
}

fn format_exact_time(timestamp_ms: i64) -> String {
    DateTime::from_timestamp_millis(timestamp_ms)
        .map(|dt| dt.with_timezone(&Local).format("%b %d, %H:%M").to_string())
        .unwrap_or_default()
}

impl AppState {
    fn refresh_entries(&mut self) {
        if let Ok(store) = self.storage.lock() {
            self.total_count = store.total_count();
            self.storage_bytes = store.disk_usage_bytes();
            if let Ok(items) = store.search(&self.query, self.filter, 160) {
                self.entries = items;
            }
        }
        if self.selected_idx >= self.entries.len() {
            self.selected_idx = self.entries.len().saturating_sub(1);
        }
    }

    fn set_status(&mut self, msg: impl Into<String>) {
        self.status_msg = Some((msg.into(), Instant::now()));
    }

    fn get_thumb(&mut self, entry: &ClipEntry) -> Option<&CachedBitmap> {
        if self.thumbs.contains_key(&entry.id) {
            touch_lru(&mut self.thumb_order, entry.id);
            return self.thumbs.get(&entry.id);
        }
        let path: &Path = entry.image_path.as_deref()?;
        let img = image::open(path).ok()?.thumbnail(128, 88).to_rgba8();
        let (w, h) = img.dimensions();
        self.thumbs.insert(
            entry.id,
            CachedBitmap {
                width: w as i32,
                height: h as i32,
                bgra: rgba_to_bgra(img.as_raw()),
            },
        );
        touch_lru(&mut self.thumb_order, entry.id);
        while self.thumb_order.len() > MAX_THUMBS {
            if let Some(old) = self.thumb_order.pop_front() {
                self.thumbs.remove(&old);
            }
        }
        self.thumbs.get(&entry.id)
    }

    fn get_preview(&mut self, entry: &ClipEntry) -> Option<&CachedBitmap> {
        if self.previews.contains_key(&entry.id) {
            touch_lru(&mut self.preview_order, entry.id);
            return self.previews.get(&entry.id);
        }
        let path: &Path = entry.image_path.as_deref()?;
        let img = image::open(path).ok()?.thumbnail(640, 360).to_rgba8();
        let (w, h) = img.dimensions();
        self.previews.insert(
            entry.id,
            CachedBitmap {
                width: w as i32,
                height: h as i32,
                bgra: rgba_to_bgra(img.as_raw()),
            },
        );
        touch_lru(&mut self.preview_order, entry.id);
        while self.preview_order.len() > MAX_PREVIEWS {
            if let Some(old) = self.preview_order.pop_front() {
                self.previews.remove(&old);
            }
        }
        self.previews.get(&entry.id)
    }

    fn show_popup(&mut self) {
        if !self.visible {
            let prev = capture_foreground_hwnd();
            if prev != self.hwnd.0 as isize {
                self.previous_hwnd = prev;
            }
        }
        self.visible = true;
        self.show_settings = false;
        self.shown_at = Instant::now();
        self.refresh_entries();
        self.pending_action = Some(PendingWinAction::Show {
            hwnd: self.hwnd,
            search_hwnd: self.search_hwnd,
        });
    }

    fn hide_popup(&mut self, restore_prev: bool) {
        if !self.visible {
            return;
        }
        self.visible = false;
        let restore_hwnd = if restore_prev && self.previous_hwnd != 0 && self.previous_hwnd != self.hwnd.0 as isize {
            self.previous_hwnd
        } else {
            0
        };
        self.pending_action = Some(PendingWinAction::Hide {
            hwnd: self.hwnd,
            restore_hwnd,
        });
    }

    fn take_pending_action(&mut self) -> Option<PendingWinAction> {
        self.pending_action.take()
    }

    fn write_entry_to_clipboard(&self, entry: &ClipEntry) -> Result<(), String> {
        match entry.kind {
            ClipKind::Text => match entry.content_text.as_deref() {
                Some(t) => write_text(t, &self.ignore_next_clipboard),
                None => Ok(()),
            },
            ClipKind::Image => match entry.image_path.as_deref() {
                Some(p) => write_image_from_path(p, &self.ignore_next_clipboard),
                None => Ok(()),
            },
        }
    }

    fn paste_selected(&mut self) {
        let Some(entry) = self.entries.get(self.selected_idx).cloned() else {
            return;
        };
        if let Err(e) = self.write_entry_to_clipboard(&entry) {
            self.set_status(format!("Copy failed: {e}"));
            return;
        }
        let target = self.previous_hwnd;
        self.hide_popup(false);
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(60));
            restore_foreground_hwnd(target);
            thread::sleep(Duration::from_millis(55));
            send_ctrl_v();
        });
    }

    fn copy_selected(&mut self) {
        let Some(entry) = self.entries.get(self.selected_idx).cloned() else {
            return;
        };
        match self.write_entry_to_clipboard(&entry) {
            Ok(()) => self.set_status("Copied"),
            Err(e) => self.set_status(format!("Copy failed: {e}")),
        }
    }

    fn copy_ocr_selected(&mut self) {
        let Some(entry) = self.entries.get(self.selected_idx).cloned() else {
            return;
        };
        if let Some(ocr) = entry.ocr_text.as_deref() {
            let clean = ocr
                .lines()
                .map(|l| l.strip_prefix("[QR] ").unwrap_or(l))
                .collect::<Vec<_>>()
                .join("\n");
            match write_text(&clean, &self.ignore_next_clipboard) {
                Ok(()) => self.set_status("Copied decoded text"),
                Err(e) => self.set_status(format!("Copy failed: {e}")),
            }
        }
    }

    fn toggle_pin_selected(&mut self) {
        let Some(id) = self.entries.get(self.selected_idx).map(|e| e.id) else {
            return;
        };
        if let Some(pinned) = self
            .storage
            .lock()
            .ok()
            .and_then(|s| s.toggle_pin(id).ok())
        {
            self.set_status(if pinned { "Pinned" } else { "Unpinned" });
        }
        self.refresh_entries();
    }

    fn delete_selected(&mut self) {
        let Some(id) = self.entries.get(self.selected_idx).map(|e| e.id) else {
            return;
        };
        self.thumbs.remove(&id);
        self.thumb_order.retain(|x| *x != id);
        self.previews.remove(&id);
        self.preview_order.retain(|x| *x != id);
        if let Ok(store) = self.storage.lock() {
            let _ = store.delete(id);
        }
        self.set_status("Deleted");
        self.refresh_entries();
    }

    fn clear_unpinned(&mut self) {
        self.thumbs.clear();
        self.thumb_order.clear();
        self.previews.clear();
        self.preview_order.clear();
        let res = self.storage.lock().map_err(|_| "Storage lock error".to_string()).and_then(|s| s.clear_unpinned());
        match res {
            Ok(n) => self.set_status(format!("Removed {n} unpinned")),
            Err(e) => self.set_status(format!("Clear failed: {e}")),
        }
        self.refresh_entries();
    }

    fn update_palette(&mut self) {
        self.palette = compute_palette(self.config.theme);
        apply_dwm_chrome(self.hwnd, self.palette.dark);
        unsafe {
            let _ = DeleteObject(HGDIOBJ(self.search_brush.0));
            self.search_brush = CreateSolidBrush(self.palette.bg_card);
            let _ = InvalidateRect(self.search_hwnd, None, true);
            let _ = InvalidateRect(self.hwnd, None, false);
        }
    }
}

fn paint_app(state: &mut AppState, hdc: HDC, cw: i32, ch: i32) {
    state.hit_boxes.clear();
    let p = state.palette;

    // 1. Window background + outer hairline
    fill_rect(
        hdc,
        RECT {
            left: 0,
            top: 0,
            right: cw,
            bottom: ch,
        },
        p.bg_window,
    );

    // 2. Top bar
    if let Some(ref logo) = state.logo_bmp {
        draw_cached_bitmap(hdc, logo, 16, 13, 26, 26);
    }
    // Visible rounded container around the native borderless EDIT search box
    draw_round_rect(
        hdc,
        RECT {
            left: 50,
            top: 10,
            right: cw - 116,
            bottom: 42,
        },
        8,
        p.bg_card,
        Some(p.border_subtle),
    );

    let count_str = format!("{}", state.total_count);
    let close_rect = RECT {
        left: cw - 48,
        top: 12,
        right: cw - 14,
        bottom: 40,
    };
    draw_round_rect(hdc, close_rect, 7, p.danger_bg, Some(p.danger_border));
    draw_text(
        hdc,
        "×",
        close_rect,
        p.danger_fg,
        state.font_close,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    state.hit_boxes.push(HitBox {
        rect: close_rect,
        action: HitAction::Close,
    });

    draw_text(
        hdc,
        &count_str,
        RECT {
            left: cw - 110,
            top: 12,
            right: cw - 58,
            bottom: 40,
        },
        p.text_muted,
        state.font_meta,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    // Divider below top bar
    fill_rect(
        hdc,
        RECT {
            left: 0,
            top: HEADER_H,
            right: cw,
            bottom: HEADER_H + 1,
        },
        p.border_subtle,
    );

    // 3. Filter strip
    let fy = HEADER_H + 8;
    let mut fx = 16;
    for (label, f) in [
        ("All", SearchFilter::All),
        ("Text", SearchFilter::Text),
        ("Images", SearchFilter::Images),
        ("Pinned", SearchFilter::Pinned),
    ] {
        let active = !state.show_settings && state.filter == f;
        let btn_r = RECT {
            left: fx,
            top: fy,
            right: fx + 68,
            bottom: fy + 26,
        };
        draw_round_rect(
            hdc,
            btn_r,
            13,
            if active { p.accent } else { p.bg_card },
            Some(if active { p.accent } else { p.border_subtle }),
        );
        draw_text(
            hdc,
            label,
            btn_r,
            if active { p.on_accent } else { p.text_secondary },
            state.font_btn,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        state.hit_boxes.push(HitBox {
            rect: btn_r,
            action: HitAction::Filter(f),
        });
        fx += 74;
    }

    // Settings toggle pill on right
    let settings_r = RECT {
        left: cw - 86,
        top: fy,
        right: cw - 16,
        bottom: fy + 26,
    };
    draw_round_rect(
        hdc,
        settings_r,
        10,
        if state.show_settings {
            p.accent
        } else {
            p.bg_card
        },
        Some(if state.show_settings {
            p.accent
        } else {
            p.border_window
        }),
    );
    draw_text(
        hdc,
        if state.show_settings { "Back" } else { "Settings" },
        settings_r,
        if state.show_settings {
            p.on_accent
        } else {
            p.text_secondary
        },
        state.font_btn,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    state.hit_boxes.push(HitBox {
        rect: settings_r,
        action: HitAction::SettingsToggle,
    });

    // Status message or hotkey hint
    let right_hint = if let Some((ref msg, at)) = state.status_msg {
        if at.elapsed() < Duration::from_secs(3) {
            msg.as_str()
        } else {
            state.config.hotkey.label.as_str()
        }
    } else {
        state.config.hotkey.label.as_str()
    };
    draw_text(
        hdc,
        right_hint,
        RECT {
            left: fx + 8,
            top: fy,
            right: settings_r.left - 12,
            bottom: fy + 26,
        },
        if state.status_msg.as_ref().map(|(_, t)| t.elapsed() < Duration::from_secs(3)).unwrap_or(false) {
            p.accent_soft
        } else {
            p.text_muted
        },
        state.font_meta,
        windows::Win32::Graphics::Gdi::DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    let body_top = HEADER_H + FILTER_H + 1;
    let body_bottom = ch - FOOTER_H;
    fill_rect(
        hdc,
        RECT {
            left: 0,
            top: body_top - 1,
            right: cw,
            bottom: body_top,
        },
        p.border_subtle,
    );

    // 4. Body (Settings OR Two-Pane List + Preview)
    if state.show_settings {
        paint_settings(state, hdc, cw, body_top, body_bottom);
    } else {
        let left_w = ((cw as f32) * 0.54) as i32;
        paint_list_pane(state, hdc, left_w, body_top, body_bottom);
        fill_rect(
            hdc,
            RECT {
                left: left_w,
                top: body_top,
                right: left_w + 1,
                bottom: body_bottom,
            },
            p.border_subtle,
        );
        paint_preview_pane(state, hdc, left_w + 1, cw, body_top, body_bottom);
    }

    // 5. Footer bar
    fill_rect(
        hdc,
        RECT {
            left: 0,
            top: body_bottom,
            right: cw,
            bottom: ch,
        },
        p.bg_panel,
    );
    fill_rect(
        hdc,
        RECT {
            left: 0,
            top: body_bottom,
            right: cw,
            bottom: body_bottom + 1,
        },
        p.border_subtle,
    );

    let mut kx = 16;
    for (k, lbl) in [
        ("Up/Down", "Move"),
        ("Click/Enter", "Paste"),
        ("Ctrl+P", "Pin"),
        ("Shift+Del", "Delete"),
        ("Esc", "Hide"),
    ] {
        let kw = (k.len() as i32 * 7) + 12;
        let kr = RECT {
            left: kx,
            top: body_bottom + 7,
            right: kx + kw,
            bottom: body_bottom + 26,
        };
        draw_round_rect(hdc, kr, 4, p.bg_keycap, Some(p.border_window));
        draw_text(
            hdc,
            k,
            kr,
            p.text_secondary,
            state.font_badge,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        kx = kr.right + 5;
        let lw = lbl.len() as i32 * 7 + 8;
        draw_text(
            hdc,
            lbl,
            RECT {
                left: kx,
                top: body_bottom + 7,
                right: kx + lw,
                bottom: body_bottom + 26,
            },
            p.text_muted,
            state.font_meta,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        kx += lw + 10;
    }

    draw_text(
        hdc,
        "Klipvoy · Native Win32",
        RECT {
            left: cw - 170,
            top: body_bottom + 7,
            right: cw - 16,
            bottom: body_bottom + 26,
        },
        p.text_muted,
        state.font_meta,
        windows::Win32::Graphics::Gdi::DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
}

fn paint_list_pane(state: &mut AppState, hdc: HDC, left_w: i32, top: i32, bottom: i32) {
    let p = state.palette;
    fill_rect(
        hdc,
        RECT {
            left: 0,
            top,
            right: left_w,
            bottom,
        },
        p.bg_window,
    );

    if state.entries.is_empty() {
        draw_text(
            hdc,
            "Nothing here yet",
            RECT {
                left: 20,
                top: top + (bottom - top) / 2 - 22,
                right: left_w - 20,
                bottom: top + (bottom - top) / 2 + 2,
            },
            p.text_secondary,
            state.font_title,
            DT_CENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        draw_text(
            hdc,
            "Copy text, links, code, or screenshots.\nEverything stays locally on this PC.",
            RECT {
                left: 20,
                top: top + (bottom - top) / 2 + 8,
                right: left_w - 20,
                bottom: top + (bottom - top) / 2 + 52,
            },
            p.text_muted,
            state.font_meta,
            DT_CENTER | DT_WORDBREAK | DT_NOPREFIX,
        );
        return;
    }

    let total_content_h = state.entries.len() as i32 * (CARD_H + CARD_GAP) + 12;
    let max_scroll = (total_content_h - (bottom - top)).max(0);
    state.list_scroll = state.list_scroll.clamp(0, max_scroll);

    let mut y = top + 8 - state.list_scroll;
    let count = state.entries.len();
    let saved_dc = unsafe { SaveDC(hdc) };
    unsafe {
        let _ = IntersectClipRect(hdc, 0, top, left_w, bottom);
    }
    for idx in 0..count {
        let card_r = RECT {
            left: 12,
            top: y,
            right: left_w - 12,
            bottom: y + CARD_H,
        };
        if card_r.bottom >= top && card_r.top <= bottom {
            let entry = state.entries[idx].clone();
            let selected = idx == state.selected_idx;
            let cat = entry.category();

            draw_round_rect(
                hdc,
                card_r,
                9,
                if selected { p.bg_card_selected } else { p.bg_card },
                Some(if selected { p.accent } else { p.border_subtle }),
            );

            let mut x = card_r.left + 10;
            if selected {
                draw_round_rect(
                    hdc,
                    RECT {
                        left: x,
                        top: card_r.top + 11,
                        right: x + 3,
                        bottom: card_r.bottom - 11,
                    },
                    2,
                    p.accent,
                    None,
                );
                x += 9;
            }

            if entry.kind == ClipKind::Image {
                if let Some(bmp) = state.get_thumb(&entry) {
                    draw_cached_bitmap(hdc, bmp, x, card_r.top + 10, 52, 38);
                } else {
                    draw_round_rect(
                        hdc,
                        RECT {
                            left: x,
                            top: card_r.top + 11,
                            right: x + 36,
                            bottom: card_r.top + 47,
                        },
                        7,
                        p.bg_card_hover,
                        Some(p.border_window),
                    );
                    draw_text(
                        hdc,
                        "IMG",
                        RECT {
                            left: x,
                            top: card_r.top + 11,
                            right: x + 36,
                            bottom: card_r.top + 47,
                        },
                        p.accent,
                        state.font_badge,
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                    );
                }
                x += 60;
            } else if let ClipCategory::ColorHex([r, g, b]) = cat {
                draw_round_rect(
                    hdc,
                    RECT {
                        left: x,
                        top: card_r.top + 11,
                        right: x + 36,
                        bottom: card_r.top + 47,
                    },
                    7,
                    rgb(r, g, b),
                    Some(p.border_window),
                );
                x += 46;
            } else {
                let (bg_c, fg_c) = match cat {
                    ClipCategory::Url => (p.cat_url_bg, p.cat_url),
                    ClipCategory::Code => (p.cat_code_bg, p.cat_code),
                    _ => (p.cat_txt_bg, p.text_secondary),
                };
                draw_round_rect(
                    hdc,
                    RECT {
                        left: x,
                        top: card_r.top + 11,
                        right: x + 36,
                        bottom: card_r.top + 47,
                    },
                    7,
                    bg_c,
                    None,
                );
                draw_text(
                    hdc,
                    cat.label(),
                    RECT {
                        left: x,
                        top: card_r.top + 11,
                        right: x + 36,
                        bottom: card_r.top + 47,
                    },
                    fg_c,
                    state.font_badge,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
                x += 46;
            }

            let title = entry.preview_title(56);
            let title_font = if matches!(cat, ClipCategory::Code) {
                state.font_mono
            } else {
                state.font_body
            };
            let text_right = if entry.pinned {
                card_r.right - 34
            } else {
                card_r.right - 12
            };
            draw_text(
                hdc,
                &title,
                RECT {
                    left: x,
                    top: card_r.top + 10,
                    right: text_right,
                    bottom: card_r.top + 32,
                },
                p.text_primary,
                title_font,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );

            let mut meta = String::new();
            if let Some(app) = entry.source_app.as_deref() {
                meta.push_str(app);
                meta.push_str(" · ");
            }
            meta.push_str(&format_relative_time(entry.created_at));
            draw_text(
                hdc,
                &meta,
                RECT {
                    left: x,
                    top: card_r.top + 32,
                    right: text_right,
                    bottom: card_r.bottom - 8,
                },
                if entry.pinned { p.accent_soft } else { p.text_muted },
                state.font_meta,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );

            if entry.pinned {
                if let Some((pw, ph, ref rgba)) = state.pin_rgba {
                    let card_bg = if selected {
                        p.bg_card_selected
                    } else {
                        p.bg_card
                    };
                    draw_rgba_on_bg(
                        hdc,
                        pw,
                        ph,
                        rgba,
                        card_bg,
                        card_r.right - 29,
                        card_r.top + 20,
                        18,
                        18,
                    );
                }
            }

            // Clamp hit box to visible body region
            let hit = RECT {
                left: card_r.left,
                top: card_r.top.max(top),
                right: card_r.right,
                bottom: card_r.bottom.min(bottom),
            };
            state.hit_boxes.push(HitBox {
                rect: hit,
                action: HitAction::Card(idx),
            });
        }
        y += CARD_H + CARD_GAP;
    }
    unsafe {
        let _ = RestoreDC(hdc, saved_dc);
    }
}

fn paint_preview_pane(state: &mut AppState, hdc: HDC, left: i32, right: i32, top: i32, bottom: i32) {
    let p = state.palette;
    fill_rect(
        hdc,
        RECT {
            left,
            top,
            right,
            bottom,
        },
        p.bg_panel,
    );

    let Some(entry) = state.entries.get(state.selected_idx).cloned() else {
        draw_text(
            hdc,
            "Select an item to preview",
            RECT {
                left,
                top,
                right,
                bottom,
            },
            p.text_muted,
            state.font_body,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        return;
    };

    let pad = 16;
    let x0 = left + pad;
    let x1 = right - pad;
    let cat = entry.category();

    // Category pill + timestamp
    let (badge_bg, badge_fg, badge_text) = match cat {
        ClipCategory::Image => (p.bg_card_selected, p.accent, "SCREENSHOT"),
        ClipCategory::Url => (p.cat_url_bg, p.cat_url, "LINK / URL"),
        ClipCategory::Code => (p.cat_code_bg, p.cat_code, "CODE / COMMAND"),
        ClipCategory::ColorHex(_) => (p.bg_card_selected, p.accent_soft, "COLOR HEX"),
        ClipCategory::Text => (p.cat_txt_bg, p.text_secondary, "TEXT"),
    };
    draw_round_rect(
        hdc,
        RECT {
            left: x0,
            top: top + 14,
            right: x0 + 112,
            bottom: top + 36,
        },
        6,
        badge_bg,
        None,
    );
    draw_text(
        hdc,
        badge_text,
        RECT {
            left: x0,
            top: top + 14,
            right: x0 + 112,
            bottom: top + 36,
        },
        badge_fg,
        state.font_badge,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    draw_text(
        hdc,
        &format_exact_time(entry.created_at),
        RECT {
            left: x0 + 120,
            top: top + 14,
            right: x1,
            bottom: top + 36,
        },
        p.text_muted,
        state.font_meta,
        windows::Win32::Graphics::Gdi::DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    let action_top = bottom - 46;
    let meta_top = action_top - 24;
    let content_top = top + 48;
    let content_bottom = meta_top - 10;

    if entry.kind == ClipKind::Image {
        let has_ocr = entry
            .ocr_text
            .as_deref()
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false);
        let img_box_bottom = if has_ocr {
            content_top + ((content_bottom - content_top) * 58) / 100
        } else {
            content_bottom
        };
        if let Some(bmp) = state.get_preview(&entry) {
            let max_w = (x1 - x0).max(40) as f32;
            let max_h = (img_box_bottom - content_top).max(40) as f32;
            let scale = (max_w / bmp.width as f32)
                .min(max_h / bmp.height as f32)
                .min(1.0);
            let dw = (bmp.width as f32 * scale) as i32;
            let dh = (bmp.height as f32 * scale) as i32;
            let dx = x0 + ((x1 - x0) - dw) / 2;
            let dy = content_top + ((img_box_bottom - content_top) - dh) / 2;
            draw_cached_bitmap(hdc, bmp, dx, dy, dw, dh);
        }

        if let Some(ocr) = entry.ocr_text.as_deref() {
            if !ocr.trim().is_empty() {
                let ocr_lbl_top = img_box_bottom + 8;
                let has_qr = ocr.contains("[QR]");
                draw_text(
                    hdc,
                    if has_qr {
                        "DECODED QR / OCR TEXT"
                    } else {
                        "EXTRACTED OCR TEXT"
                    },
                    RECT {
                        left: x0,
                        top: ocr_lbl_top,
                        right: x1 - 104,
                        bottom: ocr_lbl_top + 20,
                    },
                    p.text_muted,
                    state.font_badge,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
                let copy_ocr_r = RECT {
                    left: x1 - 98,
                    top: ocr_lbl_top - 1,
                    right: x1,
                    bottom: ocr_lbl_top + 21,
                };
                draw_round_rect(hdc, copy_ocr_r, 5, p.bg_card, Some(p.accent));
                draw_text(
                    hdc,
                    if has_qr { "Copy Decoded" } else { "Copy OCR Text" },
                    copy_ocr_r,
                    p.accent,
                    state.font_badge,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
                state.hit_boxes.push(HitBox {
                    rect: copy_ocr_r,
                    action: HitAction::CopyOcr,
                });

                let ocr_box = RECT {
                    left: x0,
                    top: ocr_lbl_top + 25,
                    right: x1,
                    bottom: content_bottom,
                };
                draw_round_rect(hdc, ocr_box, 8, p.bg_card, Some(p.border_subtle));
                draw_text(
                    hdc,
                    ocr,
                    RECT {
                        left: ocr_box.left + 10,
                        top: ocr_box.top + 8,
                        right: ocr_box.right - 10,
                        bottom: ocr_box.bottom - 8,
                    },
                    p.text_secondary,
                    state.font_meta,
                    DT_LEFT | DT_WORDBREAK | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
            }
        }
    } else if let ClipCategory::ColorHex([r, g, b]) = cat {
        let sw = RECT {
            left: x0,
            top: content_top,
            right: x1,
            bottom: content_top + 104,
        };
        draw_round_rect(hdc, sw, 10, rgb(r, g, b), Some(p.border_window));
        let label = format!(
            "{}   ·   rgb({r}, {g}, {b})",
            entry.content_text.as_deref().unwrap_or("").trim()
        );
        draw_text(
            hdc,
            &label,
            RECT {
                left: x0,
                top: sw.bottom + 14,
                right: x1,
                bottom: sw.bottom + 42,
            },
            p.text_primary,
            state.font_mono,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    } else {
        let box_r = RECT {
            left: x0,
            top: content_top,
            right: x1,
            bottom: content_bottom,
        };
        draw_round_rect(hdc, box_r, 8, p.bg_card, Some(p.border_subtle));
        let font = match cat {
            ClipCategory::Code | ClipCategory::Url => state.font_mono,
            _ => state.font_body,
        };
        let color = match cat {
            ClipCategory::Url => p.cat_url,
            _ => p.text_primary,
        };
        draw_text(
            hdc,
            entry.content_text.as_deref().unwrap_or(""),
            RECT {
                left: box_r.left + 12,
                top: box_r.top + 10,
                right: box_r.right - 12,
                bottom: box_r.bottom - 10,
            },
            color,
            font,
            DT_LEFT | DT_WORDBREAK | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }

    // Metadata line
    let mut meta = String::new();
    if let Some(app) = entry.source_app.as_deref() {
        meta.push_str(app);
        meta.push_str("  ·  ");
    }
    match entry.kind {
        ClipKind::Image => {
            if let (Some(w), Some(h)) = (entry.image_width, entry.image_height) {
                meta.push_str(&format!("{w}×{h} px"));
            }
        }
        ClipKind::Text => {
            meta.push_str(&format!(
                "{} chars · {} lines",
                entry.char_count(),
                entry.line_count()
            ));
        }
    }
    draw_text(
        hdc,
        &meta,
        RECT {
            left: x0,
            top: meta_top,
            right: x1,
            bottom: meta_top + 20,
        },
        p.text_muted,
        state.font_meta,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    // Action buttons
    let mut bx = x0;
    let paste_r = RECT { left: bx, top: action_top, right: bx + 86, bottom: action_top + 30 };
    draw_round_rect(hdc, paste_r, 7, p.accent, None);
    draw_text(hdc, "Paste", paste_r, p.on_accent, state.font_btn, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
    state.hit_boxes.push(HitBox { rect: paste_r, action: HitAction::Paste });
    bx += 94;

    let copy_r = RECT { left: bx, top: action_top, right: bx + 64, bottom: action_top + 30 };
    draw_round_rect(hdc, copy_r, 7, p.bg_card, Some(p.border_window));
    draw_text(hdc, "Copy", copy_r, p.text_primary, state.font_btn, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
    state.hit_boxes.push(HitBox { rect: copy_r, action: HitAction::Copy });
    bx += 72;

    let pin_lbl = if entry.pinned { "Unpin" } else { "Pin" };
    let pin_r = RECT { left: bx, top: action_top, right: bx + 62, bottom: action_top + 30 };
    draw_round_rect(hdc, pin_r, 7, p.bg_card, Some(p.border_window));
    draw_text(
        hdc,
        pin_lbl,
        pin_r,
        if entry.pinned { p.accent } else { p.text_secondary },
        state.font_btn,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    state.hit_boxes.push(HitBox { rect: pin_r, action: HitAction::Pin });
    bx += 70;

    let del_r = RECT { left: bx, top: action_top, right: bx + 68, bottom: action_top + 30 };
    draw_round_rect(hdc, del_r, 7, p.danger_bg, Some(p.danger_border));
    draw_text(hdc, "Delete", del_r, p.danger_fg, state.font_btn, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
    state.hit_boxes.push(HitBox { rect: del_r, action: HitAction::Delete });
}

fn paint_settings(state: &mut AppState, hdc: HDC, cw: i32, top: i32, bottom: i32) {
    let p = state.palette;
    fill_rect(
        hdc,
        RECT {
            left: 0,
            top,
            right: cw,
            bottom,
        },
        p.bg_panel,
    );

    let max_scroll = 260;
    state.settings_scroll = state.settings_scroll.clamp(0, max_scroll);
    let saved_dc = unsafe { SaveDC(hdc) };
    unsafe {
        let _ = IntersectClipRect(hdc, 0, top, cw, bottom);
    }
    let mut y = top + 16 - state.settings_scroll;
    let x0 = 24;
    let x1 = cw - 24;

    let card = |hdc: HDC, top_y: i32, h: i32, title: &str| {
        let r = RECT { left: x0, top: top_y, right: x1, bottom: top_y + h };
        draw_round_rect(hdc, r, 10, p.bg_card, Some(p.border_subtle));
        draw_text(
            hdc,
            title,
            RECT { left: x0 + 16, top: top_y + 12, right: x1 - 16, bottom: top_y + 28 },
            p.accent_soft,
            state.font_badge,
            DT_LEFT | DT_SINGLELINE | DT_NOPREFIX,
        );
    };

    // 1. Hotkey card
    card(hdc, y, 88, "GLOBAL SHORTCUT");
    let mut hx = x0 + 16;
    for preset in HotkeySpec::presets() {
        let active = state.config.hotkey.preset_id == preset.preset_id;
        let lbl = if preset.use_win_v_hook {
            "Win+V (override)".to_string()
        } else {
            preset.label.clone()
        };
        let bw = (lbl.len() as i32 * 8) + 22;
        let br = RECT { left: hx, top: y + 36, right: hx + bw, bottom: y + 66 };
        draw_round_rect(
            hdc,
            br,
            8,
            if active { p.accent } else { p.bg_panel },
            Some(if active { p.accent } else { p.border_window }),
        );
        draw_text(hdc, &lbl, br, if active { p.on_accent } else { p.text_primary }, state.font_btn, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
        state.hit_boxes.push(HitBox { rect: br, action: HitAction::HotkeyPreset(preset) });
        hx += bw + 8;
    }
    y += 100;

    // 2. Appearance & behavior
    card(hdc, y, 126, "APPEARANCE & BEHAVIOR");
    let mut tx = x0 + 16;
    for (label, mode) in [
        ("System (Auto)", ThemeMode::System),
        ("Dark", ThemeMode::Dark),
        ("Light", ThemeMode::Light),
    ] {
        let active = state.config.theme == mode;
        let bw = (label.len() as i32 * 8) + 24;
        let br = RECT { left: tx, top: y + 36, right: tx + bw, bottom: y + 64 };
        draw_round_rect(
            hdc,
            br,
            7,
            if active { p.accent } else { p.bg_panel },
            Some(if active { p.accent } else { p.border_window }),
        );
        draw_text(hdc, label, br, if active { p.on_accent } else { p.text_primary }, state.font_btn, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
        state.hit_boxes.push(HitBox { rect: br, action: HitAction::Theme(mode) });
        tx += bw + 8;
    }

    let mut bx = x0 + 16;
    for (label, on, action) in [
        ("Launch at startup", state.launch_at_startup, HitAction::ToggleStartup),
        ("Single-click pastes", state.config.single_click_paste, HitAction::ToggleSingleClickPaste),
        ("Pause capture", state.paused.load(Ordering::Relaxed), HitAction::TogglePause),
        ("Offline OCR / QR", state.config.enable_ocr, HitAction::ToggleOcr),
    ] {
        let bw = (label.len() as i32 * 7) + 34;
        let br = RECT { left: bx, top: y + 78, right: bx + bw, bottom: y + 106 };
        draw_round_rect(
            hdc,
            br,
            7,
            if on { p.bg_card_selected } else { p.bg_panel },
            Some(if on { p.accent } else { p.border_window }),
        );
        let mark = if on { format!("✓  {label}") } else { label.to_string() };
        draw_text(hdc, &mark, br, if on { p.accent_soft } else { p.text_secondary }, state.font_btn, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
        state.hit_boxes.push(HitBox { rect: br, action });
        bx += bw + 8;
    }
    y += 138;

    // 3. Retention & Storage
    card(hdc, y, 134, "RETENTION & STORAGE");
    let mut rx = x0 + 16;
    for (label, val) in [
        ("7 days", Some(7)),
        ("30 days", Some(30)),
        ("90 days", Some(90)),
        ("Never", None),
    ] {
        let active = state.config.retention_days == val;
        let br = RECT { left: rx, top: y + 36, right: rx + 78, bottom: y + 62 };
        draw_round_rect(
            hdc,
            br,
            7,
            if active { p.accent } else { p.bg_panel },
            Some(if active { p.accent } else { p.border_window }),
        );
        draw_text(hdc, label, br, if active { p.on_accent } else { p.text_primary }, state.font_btn, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
        state.hit_boxes.push(HitBox { rect: br, action: HitAction::Retention(val) });
        rx += 86;
    }

    let now = Utc::now().timestamp_millis();
    let mut cx = x0 + 16;
    for (label, action) in [
        ("Clear 1h", HitAction::ClearSince(now - 3_600_000)),
        ("Clear 24h", HitAction::ClearSince(now - 86_400_000)),
        ("Clear 7d", HitAction::ClearSince(now - 7 * 86_400_000)),
        ("Clear All Unpinned", HitAction::ClearAllUnpinned),
    ] {
        let bw = (label.len() as i32 * 7) + 22;
        let br = RECT { left: cx, top: y + 72, right: cx + bw, bottom: y + 98 };
        draw_round_rect(hdc, br, 7, p.danger_bg, Some(p.danger_border));
        draw_text(hdc, label, br, p.danger_fg, state.font_btn, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
        state.hit_boxes.push(HitBox { rect: br, action });
        cx += bw + 8;
    }

    let mb = state.storage_bytes as f64 / (1024.0 * 1024.0);
    draw_text(
        hdc,
        &format!("Disk usage: {:.2} MB  ·  {} items (pinned always kept)", mb, state.total_count),
        RECT { left: x0 + 16, top: y + 104, right: x1 - 120, bottom: y + 126 },
        p.text_muted,
        state.font_meta,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    let open_r = RECT { left: x1 - 110, top: y + 102, right: x1 - 16, bottom: y + 126 };
    draw_round_rect(hdc, open_r, 6, p.bg_panel, Some(p.border_window));
    draw_text(hdc, "Open Folder", open_r, p.text_secondary, state.font_meta, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
    state.hit_boxes.push(HitBox { rect: open_r, action: HitAction::OpenFolder });
    y += 146;

    // 4. Updates (browser only)
    card(hdc, y, 72, "UPDATES (100% OFFLINE)");
    draw_text(
        hdc,
        "Klipvoy makes zero network requests. Clicking opens GitHub Releases in your browser.",
        RECT { left: x0 + 16, top: y + 34, right: x1 - 216, bottom: y + 60 },
        p.text_secondary,
        state.font_meta,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    let upd_r = RECT { left: x1 - 204, top: y + 34, right: x1 - 16, bottom: y + 60 };
    draw_round_rect(hdc, upd_r, 7, p.bg_panel, Some(p.accent));
    draw_text(hdc, "Check Updates (Browser)", upd_r, p.accent, state.font_btn, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
    state.hit_boxes.push(HitBox { rect: upd_r, action: HitAction::CheckUpdates });
    unsafe {
        let _ = RestoreDC(hdc, saved_dc);
    }
}

fn handle_click(state: &mut AppState, x: i32, y: i32) {
    let hit = state
        .hit_boxes
        .iter()
        .rev()
        .find(|b| pt_in_rect(&b.rect, x, y))
        .map(|b| b.action.clone());

    let Some(action) = hit else {
        return;
    };

    match action {
        HitAction::Close => state.hide_popup(true),
        HitAction::SettingsToggle => {
            state.show_settings = !state.show_settings;
            state.settings_scroll = 0;
        }
        HitAction::Filter(f) => {
            state.show_settings = false;
            state.filter = f;
            state.list_scroll = 0;
            state.selected_idx = 0;
            state.refresh_entries();
        }
        HitAction::Card(idx) => {
            state.selected_idx = idx;
            if state.config.single_click_paste {
                state.paste_selected();
            } else {
                state.copy_selected();
            }
        }
        HitAction::Paste => state.paste_selected(),
        HitAction::Copy => state.copy_selected(),
        HitAction::CopyOcr => state.copy_ocr_selected(),
        HitAction::Pin => state.toggle_pin_selected(),
        HitAction::Delete => state.delete_selected(),
        HitAction::Theme(mode) => {
            state.config.theme = mode;
            state.paths.save_config(&state.config);
            state.update_palette();
        }
        HitAction::HotkeyPreset(preset) => {
            state.config.hotkey = preset.clone();
            state.paths.save_config(&state.config);
            state.hotkey_controller.rebind(preset.clone());
            state.set_status(format!("Hotkey set to {}", preset.label));
        }
        HitAction::ToggleStartup => {
            let next = !state.launch_at_startup;
            if set_launch_at_startup(next).is_ok() {
                state.launch_at_startup = next;
                state.set_status(if next { "Startup enabled" } else { "Startup disabled" });
            }
        }
        HitAction::ToggleSingleClickPaste => {
            state.config.single_click_paste = !state.config.single_click_paste;
            state.paths.save_config(&state.config);
        }
        HitAction::TogglePause => {
            let next = !state.paused.load(Ordering::Relaxed);
            state.paused.store(next, Ordering::Relaxed);
            state.set_status(if next { "Capture paused" } else { "Capture resumed" });
        }
        HitAction::ToggleOcr => {
            let next = !state.config.enable_ocr;
            state.config.enable_ocr = next;
            state.ocr_enabled.store(next, Ordering::Relaxed);
            state.paths.save_config(&state.config);
        }
        HitAction::Retention(days) => {
            state.config.retention_days = days;
            state.paths.save_config(&state.config);
            if let Some(d) = days {
                let removed = state
                    .storage
                    .lock()
                    .ok()
                    .and_then(|s| s.prune_older_than_days(d).ok())
                    .unwrap_or(0);
                state.set_status(format!("Retention {d}d ({removed} removed)"));
            } else {
                state.set_status("Keep forever");
            }
            state.refresh_entries();
        }
        HitAction::ClearSince(cutoff) => {
            let res = state
                .storage
                .lock()
                .map_err(|_| "Storage lock error".to_string())
                .and_then(|s| s.clear_since_ms(cutoff));
            state.thumbs.clear();
            state.thumb_order.clear();
            state.previews.clear();
            state.preview_order.clear();
            match res {
                Ok(removed) => state.set_status(format!("Removed {removed} items")),
                Err(e) => state.set_status(format!("Clear failed: {e}")),
            }
            state.refresh_entries();
        }
        HitAction::ClearAllUnpinned => state.clear_unpinned(),
        HitAction::OpenFolder => open_in_shell(&state.paths.data_dir.to_string_lossy()),
        HitAction::CheckUpdates => {
            open_in_shell(GITHUB_RELEASES_URL);
            state.set_status("Opened Releases in browser");
        }
    }

    unsafe {
        let _ = InvalidateRect(state.hwnd, None, false);
    }
}

fn show_tray_menu(hwnd: HWND, hotkey_label: &str, paused: bool) {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };
        let open_txt = wide(&format!("Open Klipvoy ({hotkey_label})"));
        let pause_txt = wide("Pause Capture");
        let clear_txt = wide("Clear Unpinned History");
        let quit_txt = wide("Quit");
        let _ = AppendMenuW(menu, MF_STRING, ID_TRAY_OPEN, PCWSTR(open_txt.as_ptr()));
        let _ = AppendMenuW(
            menu,
            MF_STRING | if paused { MF_CHECKED } else { MF_UNCHECKED },
            ID_TRAY_PAUSE,
            PCWSTR(pause_txt.as_ptr()),
        );
        let _ = AppendMenuW(menu, MF_STRING, ID_TRAY_CLEAR, PCWSTR(clear_txt.as_ptr()));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, ID_TRAY_QUIT, PCWSTR(quit_txt.as_ptr()));

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTALIGN | TPM_BOTTOMALIGN,
            pt.x,
            pt.y,
            0,
            hwnd,
            None,
        );
        let _ = DestroyMenu(menu);

        if cmd.0 as usize == ID_TRAY_OPEN {
            let _ = PostMessageW(hwnd, WM_APP_SHOW_FORCE, WPARAM(0), LPARAM(0));
        } else if cmd.0 as usize == ID_TRAY_PAUSE {
            if let Some(m) = APP_STATE.get() {
                if let Ok(st) = m.lock() {
                    let next = !st.paused.load(Ordering::Relaxed);
                    st.paused.store(next, Ordering::Relaxed);
                }
            }
        } else if cmd.0 as usize == ID_TRAY_CLEAR {
            if let Some(m) = APP_STATE.get() {
                if let Ok(mut st) = m.lock() {
                    st.clear_unpinned();
                }
            }
        } else if cmd.0 as usize == ID_TRAY_QUIT {
            let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
}

fn exec_pending_action(action: Option<PendingWinAction>) {
    let Some(action) = action else {
        return;
    };
    unsafe {
        match action {
            PendingWinAction::Show { hwnd, search_hwnd } => {
                center_on_cursor_monitor(hwnd);
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = SetForegroundWindow(hwnd);
                let _ = ShowWindow(search_hwnd, SW_SHOW);
                let _ = SetFocus(search_hwnd);
                let _ = InvalidateRect(hwnd, None, false);
            }
            PendingWinAction::Hide { hwnd, restore_hwnd } => {
                let _ = ShowWindow(hwnd, SW_HIDE);
                if restore_hwnd != 0 {
                    restore_foreground_hwnd(restore_hwnd);
                }
            }
        }
    }
}

extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_CREATE => {
                let cs = &*(lparam.0 as *const CREATESTRUCTW);
                let _ = cs;
                // Native borderless EDIT control for instant Windows Persian/English search input
                let edit_cls = wide("EDIT");
                let dpi = window_dpi(hwnd);
                let search = CreateWindowExW(
                    Default::default(),
                    PCWSTR(edit_cls.as_ptr()),
                    PCWSTR::null(),
                    WS_CHILD | WS_VISIBLE | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(ES_AUTOHSCROLL as u32),
                    scale_px(60, dpi),
                    scale_px(16, dpi),
                    scale_px(WIN_W - 186, dpi),
                    scale_px(22, dpi),
                    hwnd,
                    windows::Win32::UI::WindowsAndMessaging::HMENU(ID_SEARCH_EDIT as *mut _),
                    GetModuleHandleW(None).unwrap_or_default(),
                    None,
                )
                .unwrap_or_default();
                let cue = wide("Search clipboard & screenshot OCR…");
                let _ = SendMessageW(search, EM_SETCUEBANNER, WPARAM(1), LPARAM(cue.as_ptr() as isize));
                let _ = SetWindowTextW(search, PCWSTR::null());
                if let Some(m) = APP_STATE.get() {
                    if let Ok(mut st) = m.try_lock() {
                        st.hwnd = hwnd;
                        st.search_hwnd = search;
                    }
                }
                let edit_font = make_font(-scale_px(18, dpi), 500, "Segoe UI");
                let _ = SendMessageW(
                    search,
                    windows::Win32::UI::WindowsAndMessaging::WM_SETFONT,
                    WPARAM(edit_font.0 as usize),
                    LPARAM(1),
                );
                LRESULT(0)
            }
            WM_SIZE => {
                let search_hwnd = APP_STATE
                    .get()
                    .and_then(|m| m.try_lock().ok())
                    .map(|st| st.search_hwnd);
                if let Some(sh) = search_hwnd {
                    let dpi = window_dpi(hwnd);
                    let cw = (lparam.0 & 0xFFFF) as i32;
                    let logical_cw = unscale_px(cw, dpi);
                    let _ = SetWindowPos(
                        sh,
                        None,
                        scale_px(60, dpi),
                        scale_px(16, dpi),
                        scale_px((logical_cw - 186).max(160), dpi),
                        scale_px(22, dpi),
                        windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER,
                    );
                }
                let _ = InvalidateRect(hwnd, None, false);
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            windows::Win32::UI::WindowsAndMessaging::WM_CTLCOLOREDIT => {
                if let Some(m) = APP_STATE.get() {
                    if let Ok(st) = m.try_lock() {
                        let hdc = HDC(wparam.0 as *mut _);
                        let _ = SetTextColor(hdc, st.palette.text_primary);
                        let _ = windows::Win32::Graphics::Gdi::SetBkColor(hdc, st.palette.bg_card);
                        return LRESULT(st.search_brush.0 as isize);
                    }
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_COMMAND => {
                let id = (wparam.0 & 0xFFFF) as isize;
                let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
                if id == ID_SEARCH_EDIT && code == EN_CHANGE {
                    let search_hwnd = APP_STATE
                        .get()
                        .and_then(|m| m.try_lock().ok())
                        .map(|st| st.search_hwnd);
                    if let Some(sh) = search_hwnd {
                        let len = GetWindowTextLengthW(sh);
                        let mut buf = vec![0u16; (len + 1).max(1) as usize];
                        GetWindowTextW(sh, &mut buf);
                        let new_query = String::from_utf16_lossy(&buf[..len.max(0) as usize]);
                        if let Some(m) = APP_STATE.get() {
                            if let Ok(mut st) = m.try_lock() {
                                st.query = new_query;
                                st.selected_idx = 0;
                                st.list_scroll = 0;
                                st.refresh_entries();
                            }
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                LRESULT(0)
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                let cw = (rc.right - rc.left).max(1);
                let ch = (rc.bottom - rc.top).max(1);

                // Double-buffered GDI render at FULL physical DPI (zero blur!)
                let dpi = window_dpi(hwnd);
                let logical_cw = unscale_px(cw, dpi);
                let logical_ch = unscale_px(ch, dpi);
                let mem_dc = CreateCompatibleDC(hdc);
                let mem_bmp = CreateCompatibleBitmap(hdc, cw, ch);
                let old_bmp = SelectObject(mem_dc, HGDIOBJ(mem_bmp.0));

                let saved_scale = SaveDC(mem_dc);
                let _ = SetMapMode(mem_dc, MM_ANISOTROPIC);
                let _ = SetWindowExtEx(mem_dc, 96, 96, None);
                let _ = SetViewportExtEx(mem_dc, dpi, dpi, None);
                if let Some(m) = APP_STATE.get() {
                    if let Ok(mut st) = m.try_lock() {
                        paint_app(&mut st, mem_dc, logical_cw, logical_ch);
                    }
                }
                let _ = RestoreDC(mem_dc, saved_scale);

                let _ = BitBlt(hdc, 0, 0, cw, ch, mem_dc, 0, 0, SRCCOPY);
                SelectObject(mem_dc, old_bmp);
                let _ = DeleteObject(HGDIOBJ(mem_bmp.0));
                let _ = DeleteDC(mem_dc);
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_ACTIVATE => {
                let active = (wparam.0 & 0xFFFF) as u32;
                if active == 0 {
                    // WA_INACTIVE: native, 100% reliable click-outside hide!
                    let action = APP_STATE.get().and_then(|m| {
                        let mut st = m.try_lock().ok()?;
                        if st.visible && !st.show_settings && st.shown_at.elapsed() > Duration::from_millis(220) {
                            st.hide_popup(false);
                        }
                        st.take_pending_action()
                    });
                    exec_pending_action(action);
                }
                LRESULT(0)
            }
            WM_SETTINGCHANGE => {
                if let Some(m) = APP_STATE.get() {
                    if let Ok(mut st) = m.try_lock() {
                        if st.config.theme == ThemeMode::System {
                            st.update_palette();
                        }
                    }
                }
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                let dpi = window_dpi(hwnd);
                let x = unscale_px((lparam.0 & 0xFFFF) as i16 as i32, dpi);
                let y = unscale_px(((lparam.0 >> 16) & 0xFFFF) as i16 as i32, dpi);
                let mut need_paint = false;
                if let Some(m) = APP_STATE.get() {
                    if let Ok(mut st) = m.try_lock() {
                        if !st.show_settings {
                            let hovered = st.hit_boxes.iter().find_map(|b| {
                                if pt_in_rect(&b.rect, x, y) {
                                    if let HitAction::Card(idx) = b.action {
                                        return Some(idx);
                                    }
                                }
                                None
                            });
                            if let Some(idx) = hovered {
                                if idx != st.selected_idx {
                                    st.selected_idx = idx;
                                    need_paint = true;
                                }
                            }
                        }
                    }
                }
                if need_paint {
                    let _ = InvalidateRect(hwnd, None, false);
                }
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                let dpi = window_dpi(hwnd);
                let x = unscale_px((lparam.0 & 0xFFFF) as i16 as i32, dpi);
                let y = unscale_px(((lparam.0 >> 16) & 0xFFFF) as i16 as i32, dpi);
                let action = APP_STATE.get().and_then(|m| {
                    let mut st = m.try_lock().ok()?;
                    handle_click(&mut st, x, y);
                    st.take_pending_action()
                });
                exec_pending_action(action);
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                let delta = ((wparam.0 >> 16) & 0xFFFF) as i16 as i32;
                if let Some(m) = APP_STATE.get() {
                    if let Ok(mut st) = m.try_lock() {
                        let step = if delta > 0 { -48 } else { 48 };
                        if st.show_settings {
                            st.settings_scroll += step;
                        } else {
                            st.list_scroll += step;
                        }
                    }
                }
                let _ = InvalidateRect(hwnd, None, false);
                LRESULT(0)
            }
            WM_KEYDOWN => {
                let vk = wparam.0 as u16;
                let ctrl = (GetAsyncKeyState(VK_CONTROL.0 as i32) as u16) & 0x8000 != 0;
                let shift = (GetAsyncKeyState(VK_SHIFT.0 as i32) as u16) & 0x8000 != 0;
                let mut need_paint = false;
                let action = APP_STATE.get().and_then(|m| {
                    let mut st = m.try_lock().ok()?;
                    if vk == VK_ESCAPE.0 {
                        st.hide_popup(true);
                    } else if vk == VK_DOWN.0 && !st.entries.is_empty() {
                        st.selected_idx = (st.selected_idx + 1).min(st.entries.len() - 1);
                        need_paint = true;
                    } else if vk == VK_UP.0 {
                        st.selected_idx = st.selected_idx.saturating_sub(1);
                        need_paint = true;
                    } else if vk == VK_RETURN.0 {
                        st.paste_selected();
                    } else if ctrl && vk == b'P' as u16 {
                        st.toggle_pin_selected();
                        need_paint = true;
                    } else if shift && vk == VK_DELETE.0 {
                        st.delete_selected();
                        need_paint = true;
                    }
                    st.take_pending_action()
                });
                exec_pending_action(action);
                if need_paint {
                    let _ = InvalidateRect(hwnd, None, false);
                }
                LRESULT(0)
            }
            WM_APP_TOGGLE => {
                let action = APP_STATE.get().and_then(|m| {
                    let mut st = m.try_lock().ok()?;
                    if st.visible {
                        st.hide_popup(true);
                    } else {
                        st.show_popup();
                    }
                    st.take_pending_action()
                });
                exec_pending_action(action);
                LRESULT(0)
            }
            WM_APP_SHOW_FORCE => {
                let action = APP_STATE.get().and_then(|m| {
                    let mut st = m.try_lock().ok()?;
                    st.show_popup();
                    st.take_pending_action()
                });
                exec_pending_action(action);
                LRESULT(0)
            }
            WM_APP_DIRTY => {
                let mut need_paint = false;
                if let Some(m) = APP_STATE.get() {
                    if let Ok(mut st) = m.try_lock() {
                        st.refresh_entries();
                        need_paint = st.visible;
                    }
                }
                if need_paint {
                    let _ = InvalidateRect(hwnd, None, false);
                }
                LRESULT(0)
            }
            WM_APP_TRAY => {
                let event = (lparam.0 & 0xFFFF) as u32;
                if event == WM_LBUTTONDOWN {
                    let _ = PostMessageW(hwnd, WM_APP_TOGGLE, WPARAM(0), LPARAM(0));
                } else if event == WM_RBUTTONUP {
                    let (lbl, paused) = APP_STATE
                        .get()
                        .and_then(|m| m.lock().ok())
                        .map(|s| (s.config.hotkey.label.clone(), s.paused.load(Ordering::Relaxed)))
                        .unwrap_or_else(|| ("Alt+V".to_string(), false));
                    show_tray_menu(hwnd, &lbl, paused);
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                remove_tray_icon(hwnd);
                if let Some(m) = APP_STATE.get() {
                    if let Ok(st) = m.lock() {
                        st.running.store(false, Ordering::SeqCst);
                    }
                }
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                if let Some(m) = APP_STATE.get() {
                    if let Ok(st) = m.lock() {
                        let _ = DestroyIcon(st.tray_icon_handle);
                    }
                }
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn run_native_ui(
    storage: Arc<Mutex<Storage>>,
    paths: AppPaths,
    config: AppConfig,
    hotkey_controller: HotkeyController,
    ignore_next_clipboard: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    ocr_enabled: Arc<AtomicBool>,
    running: Arc<AtomicBool>,
    hotkey_rx: Receiver<()>,
    hotkey_warning: Option<String>,
    db_dirty_rx: Receiver<()>,
) {
    enable_dpi_awareness();
    let palette = compute_palette(config.theme);
    let tray_icon_handle = create_tray_icon_handle();
    let search_brush = unsafe { CreateSolidBrush(palette.bg_card) };

    let mut state = AppState {
        hwnd: HWND::default(),
        search_hwnd: HWND::default(),
        search_brush,
        pending_action: None,
        tray_icon_handle,
        logo_bmp: load_logo_bitmap(),
        pin_rgba: load_pin_rgba(),
        font_title: make_font(-19, 600, "Segoe UI"),
        font_body: make_font(-15, 400, "Segoe UI"),
        font_mono: make_font(-14, 400, "Consolas"),
        font_meta: make_font(-13, 400, "Segoe UI"),
        font_badge: make_font(-11, 700, "Segoe UI"),
        font_btn: make_font(-14, 600, "Segoe UI"),
        font_close: make_font(-22, 600, "Segoe UI"),
        storage,
        paths,
        config,
        hotkey_controller,
        ignore_next_clipboard,
        paused,
        ocr_enabled,
        running: Arc::clone(&running),
        palette,
        visible: true,
        show_settings: false,
        query: String::new(),
        filter: SearchFilter::All,
        entries: Vec::new(),
        selected_idx: 0,
        total_count: 0,
        storage_bytes: 0,
        list_scroll: 0,
        settings_scroll: 0,
        previous_hwnd: capture_foreground_hwnd(),
        shown_at: Instant::now(),
        status_msg: hotkey_warning.map(|m| (m, Instant::now())),
        launch_at_startup: is_launch_at_startup_enabled(),
        thumbs: HashMap::new(),
        thumb_order: VecDeque::new(),
        previews: HashMap::new(),
        preview_order: VecDeque::new(),
        hit_boxes: Vec::new(),
    };
    state.refresh_entries();
    let _ = APP_STATE.set(Mutex::new(state));

    unsafe {
        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let cls_name = wide("KlipvoyMainWnd");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinst,
            lpszClassName: PCWSTR(cls_name.as_ptr()),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let title = wide("Klipvoy");
        let init_dpi = window_dpi(HWND::default());
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            PCWSTR(cls_name.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_POPUP | WS_THICKFRAME,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            scale_px(WIN_W, init_dpi),
            scale_px(WIN_H, init_dpi),
            None,
            None,
            hinst,
            None,
        )
        .expect("Failed to create Klipvoy native Win32 window");

        apply_dwm_chrome(hwnd, palette.dark);
        add_tray_icon(hwnd, tray_icon_handle);
        center_on_cursor_monitor(hwnd);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let search_hwnd = APP_STATE
            .get()
            .and_then(|m| m.try_lock().ok())
            .map(|st| st.search_hwnd);
        if let Some(sh) = search_hwnd {
            let _ = SetFocus(sh);
        }

        // Background forwarder threads (zero polling — pure blocking recv -> PostMessageW)
        let hwnd_hk = hwnd.0 as isize;
        let run_hk = Arc::clone(&running);
        thread::spawn(move || {
            while run_hk.load(Ordering::Relaxed) && hotkey_rx.recv().is_ok() {
                let _ = PostMessageW(HWND(hwnd_hk as *mut _), WM_APP_TOGGLE, WPARAM(0), LPARAM(0));
            }
        });

        let hwnd_db = hwnd.0 as isize;
        let run_db = Arc::clone(&running);
        thread::spawn(move || {
            while run_db.load(Ordering::Relaxed) && db_dirty_rx.recv().is_ok() {
                let _ = PostMessageW(HWND(hwnd_db as *mut _), WM_APP_DIRTY, WPARAM(0), LPARAM(0));
            }
        });

        // Pure Win32 message loop: literally 0.00% CPU when idle or hidden!
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND(std::ptr::null_mut()), 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    // Keep unused imports silenced cleanly across configurations
    let _ = (VK_MENU, VK_LBUTTON);
}
