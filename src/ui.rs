use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use chrono::{DateTime, Local, Utc};
use crossbeam_channel::{select, Receiver};
use egui::{
    Align, Color32, CornerRadius, FontId, Key, Layout, Margin, Rect, RichText, ScrollArea, Sense,
    Stroke, TextureHandle, TextureOptions, Vec2,
};
use tray_icon::menu::MenuEvent;
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconEvent};

use crate::clipboard::{
    capture_foreground_hwnd, restore_foreground_hwnd, send_ctrl_v, write_image_bytes, write_text,
};
use crate::config::{
    is_launch_at_startup_enabled, set_launch_at_startup, windows_prefers_dark_mode, AppConfig,
    AppPaths, HotkeySpec, ThemeMode, GITHUB_RELEASES_URL,
};
use crate::hotkey::HotkeyController;
use crate::models::{ClipCategory, ClipEntry, ClipKind, SearchFilter};
use crate::rtl;
use crate::storage::Storage;

// Adaptive Dark / Light Indigo palette for Klipvoy
static ACTIVE_DARK: AtomicBool = AtomicBool::new(true);

#[inline]
fn is_dark() -> bool { ACTIVE_DARK.load(Ordering::Relaxed) }

fn bg_window() -> Color32 { if is_dark() { Color32::from_rgb(16, 18, 24) } else { Color32::from_rgb(246, 247, 251) } }
fn bg_panel() -> Color32 { if is_dark() { Color32::from_rgb(20, 22, 30) } else { Color32::from_rgb(239, 241, 247) } }
fn bg_card() -> Color32 { if is_dark() { Color32::from_rgb(25, 28, 38) } else { Color32::from_rgb(255, 255, 255) } }
fn bg_card_hover() -> Color32 { if is_dark() { Color32::from_rgb(33, 37, 50) } else { Color32::from_rgb(236, 239, 248) } }
fn bg_card_selected() -> Color32 { if is_dark() { Color32::from_rgb(33, 34, 58) } else { Color32::from_rgb(232, 234, 253) } }
fn bg_keycap() -> Color32 { if is_dark() { Color32::from_rgb(31, 34, 46) } else { Color32::from_rgb(230, 233, 242) } }

fn border_window() -> Color32 { if is_dark() { Color32::from_rgb(48, 52, 68) } else { Color32::from_rgb(212, 217, 230) } }
fn border_subtle() -> Color32 { if is_dark() { Color32::from_rgb(36, 40, 54) } else { Color32::from_rgb(225, 229, 239) } }
fn border_selected() -> Color32 { if is_dark() { Color32::from_rgb(99, 102, 241) } else { Color32::from_rgb(79, 70, 229) } }

fn accent() -> Color32 { if is_dark() { Color32::from_rgb(99, 102, 241) } else { Color32::from_rgb(79, 70, 229) } }
fn accent_soft() -> Color32 { if is_dark() { Color32::from_rgb(165, 169, 252) } else { Color32::from_rgb(67, 56, 202) } }
fn on_accent() -> Color32 { Color32::WHITE }

fn text_primary() -> Color32 { if is_dark() { Color32::from_rgb(238, 240, 248) } else { Color32::from_rgb(22, 26, 36) } }
fn text_secondary() -> Color32 { if is_dark() { Color32::from_rgb(176, 182, 200) } else { Color32::from_rgb(68, 76, 96) } }
fn text_muted() -> Color32 { if is_dark() { Color32::from_rgb(122, 130, 152) } else { Color32::from_rgb(112, 120, 140) } }

fn cat_url() -> Color32 { if is_dark() { Color32::from_rgb(96, 165, 250) } else { Color32::from_rgb(37, 99, 235) } }
fn cat_code() -> Color32 { if is_dark() { Color32::from_rgb(52, 211, 153) } else { Color32::from_rgb(5, 150, 105) } }
fn cat_img() -> Color32 { accent() }
fn cat_txt() -> Color32 { if is_dark() { Color32::from_rgb(164, 172, 194) } else { Color32::from_rgb(92, 100, 120) } }

pub struct TrayMenuIds {
    pub show_id: String,
    pub clear_id: String,
    pub quit_id: String,
}

const MAX_THUMBS: usize = 24;
const MAX_PREVIEWS: usize = 4;

pub struct AmberClipApp {
    storage: Arc<Mutex<Storage>>,
    paths: AppPaths,
    config: AppConfig,
    hotkey_controller: HotkeyController,
    ignore_next_clipboard: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    excluded_apps_shared: Arc<Mutex<Vec<String>>>,
    ocr_enabled: Arc<AtomicBool>,
    #[allow(dead_code)]
    running: Arc<AtomicBool>,
    // Held on the struct so Windows never removes the tray icon
    _tray_icon: TrayIcon,
    db_dirty_rx: Receiver<()>,

    query: String,
    last_query: String,
    filter: SearchFilter,
    last_filter: SearchFilter,
    entries: Vec<ClipEntry>,
    selected_idx: usize,
    total_count: usize,
    thumbs: HashMap<i64, TextureHandle>,
    thumb_order: VecDeque<i64>,
    previews: HashMap<i64, (TextureHandle, Vec2)>,
    preview_order: VecDeque<i64>,
    logo_tex: Option<TextureHandle>,
    show_settings: bool,
    recording_hotkey: bool,
    launch_at_startup: bool,
    new_excluded_app: String,
    storage_bytes: u64,

    hwnd_raw: Arc<AtomicIsize>,
    visible: Arc<AtomicBool>,
    hide_pending: Arc<AtomicBool>,
    focus_search_pending: Arc<AtomicBool>,
    refresh_pending: Arc<AtomicBool>,
    previous_hwnd: Arc<AtomicIsize>,
    saved_pos: Arc<Mutex<Option<(i32, i32)>>>,
    was_focused: bool,
    shown_at: Arc<Mutex<Instant>>,
    last_theme_check: Option<Instant>,
    status_msg: Option<(String, Instant)>,
}

impl AmberClipApp {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        storage: Arc<Mutex<Storage>>,
        paths: AppPaths,
        config: AppConfig,
        hotkey_controller: HotkeyController,
        ignore_next_clipboard: Arc<AtomicBool>,
        paused: Arc<AtomicBool>,
        excluded_apps_shared: Arc<Mutex<Vec<String>>>,
        ocr_enabled: Arc<AtomicBool>,
        running: Arc<AtomicBool>,
        tray_icon: TrayIcon,
        hotkey_rx: Receiver<()>,
        hotkey_warning: Option<String>,
        tray_menu_rx: Receiver<MenuEvent>,
        tray_menu_ids: TrayMenuIds,
        db_dirty_rx: Receiver<()>,
    ) -> Self {
        configure_visuals(&cc.egui_ctx);

        let initial_hwnd = extract_win32_hwnd(cc);
        let hwnd_raw = Arc::new(AtomicIsize::new(initial_hwnd));
        let visible = Arc::new(AtomicBool::new(true));
        let focus_search_pending = Arc::new(AtomicBool::new(true));
        let refresh_pending = Arc::new(AtomicBool::new(false));
        let previous_hwnd = Arc::new(AtomicIsize::new(0));
        let hide_pending = Arc::new(AtomicBool::new(false));
        let saved_pos = Arc::new(Mutex::new(None));
        let shown_at = Arc::new(Mutex::new(Instant::now()));

        // Dedicated background controller thread: calls Win32 ShowWindow/SetForegroundWindow
        // directly so hotkey & tray ALWAYS work even when eframe's update() is suspended while hidden.
        let tray_icon_rx = TrayIconEvent::receiver().clone();
        let ctrl_hwnd = Arc::clone(&hwnd_raw);
        let ctrl_visible = Arc::clone(&visible);
        let ctrl_hide_pending = Arc::clone(&hide_pending);
        let ctrl_saved_pos = Arc::clone(&saved_pos);
        let ctrl_focus = Arc::clone(&focus_search_pending);
        let ctrl_refresh = Arc::clone(&refresh_pending);
        let ctrl_prev = Arc::clone(&previous_hwnd);
        let ctrl_shown_at = Arc::clone(&shown_at);
        let ctrl_storage = Arc::clone(&storage);
        let ctrl_running = Arc::clone(&running);
        let ctrl_ctx = cc.egui_ctx.clone();
        let show_id = tray_menu_ids.show_id;
        let clear_id = tray_menu_ids.clear_id;
        let quit_id = tray_menu_ids.quit_id;

        thread::spawn(move || {
            let toggle = |hwnd_val: isize, force_show: bool| {
                let is_vis = ctrl_visible.load(Ordering::SeqCst);
                if is_vis && !force_show {
                    ctrl_hide_pending.store(true, Ordering::SeqCst);
                    ctrl_ctx.request_repaint();
                } else {
                    if !is_vis {
                        let prev = capture_foreground_hwnd();
                        if prev != hwnd_val {
                            ctrl_prev.store(prev, Ordering::SeqCst);
                        }
                    }
                    ctrl_visible.store(true, Ordering::SeqCst);
                    ctrl_focus.store(true, Ordering::SeqCst);
                    ctrl_refresh.store(true, Ordering::SeqCst);
                    if let Ok(mut t) = ctrl_shown_at.lock() {
                        *t = Instant::now();
                    }
                    // Show & focus via Win32 (works even when winit's update() is suspended)
                    let pos = ctrl_saved_pos.lock().ok().and_then(|g| *g);
                    native_show_and_focus_window(hwnd_val, pos);
                    ctrl_ctx.request_repaint();
                }
            };

            loop {
                if !ctrl_running.load(Ordering::Relaxed) {
                    break;
                }
                select! {
                    recv(hotkey_rx) -> msg => {
                        if msg.is_err() { break; }
                        toggle(ctrl_hwnd.load(Ordering::SeqCst), false);
                    }
                    recv(tray_menu_rx) -> msg => {
                        let Ok(evt) = msg else { break; };
                        let id = evt.id().0.as_str();
                        if id == show_id {
                            toggle(ctrl_hwnd.load(Ordering::SeqCst), true);
                        } else if id == clear_id {
                            if let Ok(store) = ctrl_storage.lock() {
                                let _ = store.clear_unpinned();
                            }
                            ctrl_refresh.store(true, Ordering::SeqCst);
                            ctrl_ctx.request_repaint();
                        } else if id == quit_id {
                            ctrl_running.store(false, Ordering::SeqCst);
                            native_close_window(ctrl_hwnd.load(Ordering::SeqCst));
                            break;
                        }
                    }
                    recv(tray_icon_rx) -> msg => {
                        let Ok(evt) = msg else { break; };
                        if let TrayIconEvent::Click {
                            button: MouseButton::Left,
                            button_state: MouseButtonState::Up,
                            ..
                        } = evt
                        {
                            toggle(ctrl_hwnd.load(Ordering::SeqCst), false);
                        }
                    }
                }
            }
        });

        let logo_tex = image::load_from_memory(include_bytes!("../assets/klipvoy.png"))
            .ok()
            .map(|img| {
                let small = img.thumbnail(64, 64).to_rgba8();
                let (w, h) = small.dimensions();
                let color_img = egui::ColorImage::from_rgba_unmultiplied(
                    [w as usize, h as usize],
                    small.as_raw(),
                );
                cc.egui_ctx
                    .load_texture("klipvoy_logo", color_img, TextureOptions::LINEAR)
            });

        let mut app = Self {
            storage,
            paths,
            config,
            hotkey_controller,
            ignore_next_clipboard,
            paused,
            excluded_apps_shared,
            ocr_enabled,
            running,
            _tray_icon: tray_icon,
            db_dirty_rx,
            query: String::new(),
            last_query: String::from("\0"),
            filter: SearchFilter::All,
            last_filter: SearchFilter::All,
            entries: Vec::new(),
            selected_idx: 0,
            total_count: 0,
            thumbs: HashMap::new(),
            thumb_order: VecDeque::new(),
            previews: HashMap::new(),
            preview_order: VecDeque::new(),
            logo_tex,
            show_settings: false,
            recording_hotkey: false,
            launch_at_startup: is_launch_at_startup_enabled(),
            new_excluded_app: String::new(),
            storage_bytes: 0,
            hwnd_raw,
            visible,
            hide_pending,
            focus_search_pending,
            refresh_pending,
            previous_hwnd,
            saved_pos,
            was_focused: false,
            shown_at,
            last_theme_check: None,
            status_msg: hotkey_warning.map(|m| (m, Instant::now())),
        };
        app.refresh_entries();
        app
    }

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
        self.last_query = self.query.clone();
        self.last_filter = self.filter;
    }

    fn hide_popup(&mut self, ctx: &egui::Context, restore_focus: bool) {
        self.visible.store(false, Ordering::SeqCst);
        let hwnd_val = self.hwnd_raw.load(Ordering::SeqCst);
        let prev = self.previous_hwnd.load(Ordering::SeqCst);
        // Save current on-screen position before moving the hidden HWND off-screen
        if let Some(pos) = native_get_window_pos(hwnd_val) {
            if pos.0 > -10000 && pos.1 > -10000 {
                if let Ok(mut g) = self.saved_pos.lock() {
                    *g = Some(pos);
                }
            }
        }
        // Release capture, drop topmost, mark WS_EX_TRANSPARENT, move off-screen, and hide
        // so Windows can NEVER route WM_MOUSEWHEEL to a hidden Klipvoy ghost surface.
        native_cleanup_on_hide(hwnd_val);
        // Tell winit directly so it enters idle wait (0% CPU) instead of spinning on a hidden HWND.
        ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(
            egui::WindowLevel::Normal,
        ));
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        if restore_focus && prev != 0 && prev != hwnd_val {
            restore_foreground_hwnd(prev);
        }
    }

    fn copy_only_selected(&mut self) {
        let Some(entry) = self.entries.get(self.selected_idx).cloned() else {
            return;
        };
        let result = self.write_entry_to_clipboard(&entry);
        match result {
            Ok(()) => self.set_status("Copied to clipboard"),
            Err(e) => self.set_status(format!("Copy failed: {e}")),
        }
    }

    fn paste_selected(&mut self, ctx: &egui::Context) {
        let Some(entry) = self.entries.get(self.selected_idx).cloned() else {
            return;
        };
        if let Err(e) = self.write_entry_to_clipboard(&entry) {
            self.set_status(format!("Copy failed: {e}"));
            return;
        }

        let target_hwnd = self.previous_hwnd.load(Ordering::SeqCst);
        self.hide_popup(ctx, false);
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(60));
            restore_foreground_hwnd(target_hwnd);
            thread::sleep(Duration::from_millis(55));
            send_ctrl_v();
        });
    }

    fn write_entry_to_clipboard(&self, entry: &ClipEntry) -> Result<(), String> {
        match entry.kind {
            ClipKind::Text => {
                if let Some(text) = entry.content_text.as_deref() {
                    write_text(text, &self.ignore_next_clipboard)
                } else {
                    Ok(())
                }
            }
            ClipKind::Image => {
                if let Some(path) = entry.image_path.as_deref() {
                    let bytes = self
                        .storage
                        .lock()
                        .ok()
                        .and_then(|s| s.read_image_bytes(path).ok())
                        .ok_or_else(|| "Failed to decrypt screenshot".to_string())?;
                    write_image_bytes(&bytes, &self.ignore_next_clipboard)
                } else {
                    Ok(())
                }
            }
        }
    }

    fn toggle_pin_selected(&mut self) {
        let Some(id) = self.entries.get(self.selected_idx).map(|e| e.id) else {
            return;
        };
        let pinned_result = self
            .storage
            .lock()
            .ok()
            .and_then(|store| store.toggle_pin(id).ok());
        if let Some(pinned) = pinned_result {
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

    #[allow(dead_code)]
    fn clear_unpinned(&mut self) {
        self.thumbs.clear();
        self.thumb_order.clear();
        self.previews.clear();
        self.preview_order.clear();
        if let Ok(store) = self.storage.lock() {
            let _ = store.clear_unpinned();
        }
        self.set_status("Cleared unpinned items");
        self.refresh_entries();
    }

    fn set_status(&mut self, msg: impl Into<String>) {
        self.status_msg = Some((msg.into(), Instant::now()));
    }

    fn poll_background_events(&mut self, _ctx: &egui::Context) {
        let mut dirty = self.refresh_pending.swap(false, Ordering::SeqCst);
        while self.db_dirty_rx.try_recv().is_ok() {
            dirty = true;
        }
        if dirty && self.visible.load(Ordering::SeqCst) {
            self.refresh_entries();
        }
    }

    fn get_or_load_thumb(
        &mut self,
        ctx: &egui::Context,
        entry: &ClipEntry,
    ) -> Option<TextureHandle> {
        if let Some(handle) = self.thumbs.get(&entry.id).cloned() {
            touch_lru(&mut self.thumb_order, entry.id);
            return Some(handle);
        }
        let path: &Path = entry.image_path.as_deref()?;
        let bytes = self
            .storage
            .lock()
            .ok()
            .and_then(|s| s.read_image_bytes(path).ok())?;
        let img = image::load_from_memory(&bytes).ok()?;
        let thumb = img.thumbnail(88, 60).to_rgba8();
        let (w, h) = thumb.dimensions();
        let color_img =
            egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], thumb.as_raw());
        let handle = ctx.load_texture(
            format!("clip-thumb-{}", entry.id),
            color_img,
            TextureOptions::LINEAR,
        );
        self.thumbs.insert(entry.id, handle.clone());
        touch_lru(&mut self.thumb_order, entry.id);
        while self.thumb_order.len() > MAX_THUMBS {
            if let Some(old_id) = self.thumb_order.pop_front() {
                self.thumbs.remove(&old_id);
            }
        }
        Some(handle)
    }

    fn get_or_load_preview(
        &mut self,
        ctx: &egui::Context,
        entry: &ClipEntry,
    ) -> Option<(TextureHandle, Vec2)> {
        if let Some(cached) = self.previews.get(&entry.id).cloned() {
            touch_lru(&mut self.preview_order, entry.id);
            return Some(cached);
        }
        let path: &Path = entry.image_path.as_deref()?;
        let bytes = self
            .storage
            .lock()
            .ok()
            .and_then(|s| s.read_image_bytes(path).ok())?;
        let img = image::load_from_memory(&bytes).ok()?;
        let scaled = img.thumbnail(720, 480).to_rgba8();
        let (w, h) = scaled.dimensions();
        let color_img =
            egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], scaled.as_raw());
        let handle = ctx.load_texture(
            format!("clip-preview-{}", entry.id),
            color_img,
            TextureOptions::LINEAR,
        );
        let size = Vec2::new(w as f32, h as f32);
        self.previews.insert(entry.id, (handle.clone(), size));
        touch_lru(&mut self.preview_order, entry.id);
        while self.preview_order.len() > MAX_PREVIEWS {
            if let Some(old_id) = self.preview_order.pop_front() {
                self.previews.remove(&old_id);
            }
        }
        Some((handle, size))
    }

    fn render_top_bar(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        let bar_rect = ui.available_rect_before_wrap();
        let drag_bar = Rect::from_min_size(bar_rect.min, Vec2::new(bar_rect.width() - 90.0, 56.0));
        let drag_resp = ui.interact(drag_bar, ui.id().with("drag_title"), Sense::drag());
        if drag_resp.drag_started() {
            ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }

        egui::Frame::new()
            .fill(bg_window())
            .inner_margin(Margin::symmetric(18, 12))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    // Official Klipvoy logo mark
                    let (icon_rect, _) = ui.allocate_exact_size(Vec2::new(24.0, 24.0), Sense::hover());
                    if let Some(tex) = &self.logo_tex {
                        ui.painter().image(
                            tex.id(),
                            icon_rect,
                            Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                            Color32::WHITE,
                        );
                    } else {
                        let c = icon_rect.center();
                        let diamond = vec![
                            egui::pos2(c.x, c.y - 9.0),
                            egui::pos2(c.x + 9.0, c.y),
                            egui::pos2(c.x, c.y + 9.0),
                            egui::pos2(c.x - 9.0, c.y),
                        ];
                        ui.painter().add(egui::Shape::convex_polygon(
                            diamond,
                            accent(),
                            Stroke::NONE,
                        ));
                    }
                    ui.add_space(6.0);

                    // Seamless command-palette search input
                    let search_width = (ui.available_width() - 165.0).max(180.0);
                    let search_resp = ui.add_sized(
                        [search_width, 28.0],
                        egui::TextEdit::singleline(&mut self.query)
                            .hint_text(
                                RichText::new("Search clipboard & screenshot OCR…")
                                    .color(text_muted())
                                    .size(15.5),
                            )
                            .frame(false)
                            .font(FontId::proportional(15.5))
                            .text_color(text_primary()),
                    );
                    if self.focus_search_pending.swap(false, Ordering::SeqCst) {
                        search_resp.request_focus();
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        // Close button
                        let close_btn = egui::Button::new(
                            RichText::new("×").size(16.0).color(text_muted()),
                        )
                        .fill(Color32::TRANSPARENT)
                        .stroke(Stroke::NONE)
                        .corner_radius(CornerRadius::same(6));
                        if ui
                            .add_sized([28.0, 26.0], close_btn)
                            .on_hover_text("Hide to tray (Esc)")
                            .clicked()
                        {
                            self.hide_popup(ctx, true);
                        }

                        ui.add_space(4.0);

                        // Show status badge only when capture is actually paused (no clutter)
                        if self.paused.load(Ordering::Relaxed) {
                            let badge_bg = if is_dark() {
                                Color32::from_rgb(38, 34, 62)
                            } else {
                                Color32::from_rgb(236, 238, 255)
                            };
                            let badge_border = if is_dark() {
                                Color32::from_rgb(78, 82, 168)
                            } else {
                                Color32::from_rgb(182, 186, 245)
                            };
                            egui::Frame::new()
                                .fill(badge_bg)
                                .stroke(Stroke::new(1.0_f32, badge_border))
                                .corner_radius(CornerRadius::same(10))
                                .inner_margin(Margin::symmetric(8, 3))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 5.0;
                                        let (dot_r, _) =
                                            ui.allocate_exact_size(Vec2::new(7.0, 7.0), Sense::hover());
                                        ui.painter().circle_filled(dot_r.center(), 3.2, accent());
                                        ui.label(
                                            RichText::new("Paused")
                                                .size(10.5)
                                                .strong()
                                                .color(accent()),
                                        );
                                    });
                                });
                            ui.add_space(6.0);
                        }

                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(format!("{}", self.total_count))
                                .size(11.5)
                                .color(text_muted()),
                        );
                    });
                });
            });

        // Subtle divider
        let y = ui.cursor().top();
        let x0 = ui.max_rect().left();
        let x1 = ui.max_rect().right();
        ui.painter()
            .line_segment([egui::pos2(x0, y), egui::pos2(x1, y)], Stroke::new(1.0_f32, border_subtle()));
    }

    fn render_filter_strip(&mut self, ui: &mut egui::Ui) {
        egui::Frame::new()
            .fill(bg_window())
            .inner_margin(Margin::symmetric(16, 8))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    for (label, f) in [
                        ("All", SearchFilter::All),
                        ("Text", SearchFilter::Text),
                        ("Images", SearchFilter::Images),
                        ("Pinned", SearchFilter::Pinned),
                    ] {
                        let active = self.filter == f;
                        let btn = egui::Button::new(
                            RichText::new(label)
                                .size(12.0)
                                .strong()
                                .color(if active { on_accent() } else { text_secondary() }),
                        )
                        .fill(if active { accent() } else { bg_card() })
                        .stroke(Stroke::new(
                            1.0_f32,
                            if active { accent() } else { border_subtle() },
                        ))
                        .corner_radius(CornerRadius::same(14));
                        if ui.add_sized([68.0, 24.0], btn).clicked() {
                            self.filter = f;
                        }
                        ui.add_space(4.0);
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if let Some((msg, at)) = &self.status_msg {
                            if at.elapsed() < Duration::from_secs(3) {
                                ui.label(RichText::new(msg).size(11.5).color(accent_soft()));
                            } else {
                                self.status_msg = None;
                            }
                        } else {
                            let settings_btn = egui::Button::new(
                                RichText::new(if self.show_settings {
                                    "Back"
                                } else {
                                    "Settings"
                                })
                                .size(11.0)
                                .color(if self.show_settings { accent() } else { text_secondary() }),
                            )
                            .fill(bg_card())
                            .stroke(Stroke::new(
                                1.0_f32,
                                if self.show_settings {
                                    border_selected()
                                } else {
                                    border_subtle()
                                },
                            ))
                            .corner_radius(CornerRadius::same(10));
                            if ui.add_sized([64.0, 22.0], settings_btn).clicked() {
                                self.show_settings = !self.show_settings;
                            }
                            ui.add_space(8.0);
                            ui.label(
                                RichText::new(&self.config.hotkey.label)
                                    .size(10.5)
                                    .color(text_muted()),
                            );
                        }
                    });
                });
            });

        let y = ui.cursor().top();
        let x0 = ui.max_rect().left();
        let x1 = ui.max_rect().right();
        ui.painter()
            .line_segment([egui::pos2(x0, y), egui::pos2(x1, y)], Stroke::new(1.0_f32, border_subtle()));
    }

    fn render_list_pane(
        &mut self,
        ctx: &egui::Context,
        ui: &mut egui::Ui,
        height: f32,
    ) -> Option<usize> {
        let mut clicked_paste = None;

        ScrollArea::vertical()
            .id_salt("clip_list_scroll")
            .max_height(height)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.vertical(|ui| {
                    ui.add_space(6.0);
                    if self.entries.is_empty() {
                        let pad_top = (height * 0.34).max(32.0);
                        ui.add_space(pad_top);
                        ui.vertical_centered(|ui| {
                            ui.label(
                                RichText::new("Nothing here yet")
                                    .size(15.0)
                                    .strong()
                                    .color(text_secondary()),
                            );
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new("Copy text, links, code, or screenshots.\nEverything stays privately on this PC.")
                                    .size(12.0)
                                    .color(text_muted()),
                            );
                        });
                        return;
                    }

                    let card_w = (ui.available_width() - 4.0).max(160.0);
                    for idx in 0..self.entries.len() {
                        let entry = self.entries[idx].clone();
                        let is_selected = idx == self.selected_idx;
                        let cat = entry.category();
                        let thumb = if entry.kind == ClipKind::Image {
                            self.get_or_load_thumb(ctx, &entry)
                        } else {
                            None
                        };

                        let row_bg = if is_selected {
                            bg_card_selected()
                        } else {
                            bg_card()
                        };
                        let row_border = if is_selected {
                            border_selected()
                        } else {
                            border_subtle()
                        };

                        let card = egui::Frame::new()
                            .fill(row_bg)
                            .stroke(Stroke::new(1.0_f32, row_border))
                            .corner_radius(CornerRadius::same(9))
                            .inner_margin(Margin::symmetric(10, 8))
                            .show(ui, |ui| {
                                ui.set_width((card_w - 20.0).max(140.0));
                                ui.horizontal(|ui| {
                                    // Left amber active bar
                                    if is_selected {
                                        let (bar_r, _) =
                                            ui.allocate_exact_size(Vec2::new(3.0, 34.0), Sense::hover());
                                        ui.painter().rect_filled(
                                            bar_r,
                                            CornerRadius::same(2),
                                            accent(),
                                        );
                                        ui.add_space(4.0);
                                    }

                                    // Thumbnail OR semantic category badge / color swatch
                                    if let Some(tex) = thumb {
                                        let (img_rect, _) =
                                            ui.allocate_exact_size(Vec2::new(48.0, 34.0), Sense::hover());
                                        ui.painter().image(
                                            tex.id(),
                                            img_rect,
                                            Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                                            Color32::WHITE,
                                        );
                                        ui.painter().rect_stroke(
                                            img_rect,
                                            CornerRadius::same(5),
                                            Stroke::new(1.0_f32, border_window()),
                                            egui::StrokeKind::Inside,
                                        );
                                    } else if let ClipCategory::ColorHex([r, g, b]) = cat {
                                        let (sw, _) =
                                            ui.allocate_exact_size(Vec2::new(34.0, 34.0), Sense::hover());
                                        ui.painter().rect_filled(
                                            sw,
                                            CornerRadius::same(7),
                                            Color32::from_rgb(r, g, b),
                                        );
                                        ui.painter().rect_stroke(
                                            sw,
                                            CornerRadius::same(7),
                                            Stroke::new(1.0_f32, border_window()),
                                            egui::StrokeKind::Inside,
                                        );
                                    } else {
                                        let accent = category_color(cat);
                                        egui::Frame::new()
                                            .fill(Color32::from_rgba_unmultiplied(
                                                accent.r(),
                                                accent.g(),
                                                accent.b(),
                                                26,
                                            ))
                                            .stroke(Stroke::new(
                                                1.0_f32,
                                                Color32::from_rgba_unmultiplied(
                                                    accent.r(),
                                                    accent.g(),
                                                    accent.b(),
                                                    70,
                                                ),
                                            ))
                                            .corner_radius(CornerRadius::same(7))
                                            .inner_margin(Margin::symmetric(0, 0))
                                            .show(ui, |ui| {
                                                ui.add_sized(
                                                    [34.0, 34.0],
                                                    egui::Label::new(
                                                        RichText::new(cat.label())
                                                            .size(9.5)
                                                            .strong()
                                                            .color(accent),
                                                    ),
                                                );
                                            });
                                    }

                                    ui.add_space(6.0);

                                    // Title & subtle metadata
                                    ui.vertical(|ui| {
                                        let title = rtl::shape_for_display(&entry.preview_title(44));
                                        let title_font = if matches!(cat, ClipCategory::Code) {
                                            FontId::monospace(12.2)
                                        } else {
                                            FontId::proportional(13.2)
                                        };
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(title)
                                                    .font(title_font)
                                                    .color(text_primary()),
                                            )
                                            .truncate(),
                                        );
                                        ui.horizontal(|ui| {
                                            if entry.pinned {
                                                ui.label(
                                                    RichText::new("Pinned")
                                                        .size(10.5)
                                                        .strong()
                                                        .color(accent()),
                                                );
                                                ui.label(RichText::new("·").size(10.5).color(text_muted()));
                                            }
                                            if let Some(app) = entry.source_app.as_deref() {
                                                ui.label(
                                                    RichText::new(app)
                                                        .size(10.5)
                                                        .color(text_muted()),
                                                );
                                                ui.label(RichText::new("·").size(10.5).color(text_muted()));
                                            }
                                            ui.label(
                                                RichText::new(format_relative_time(entry.created_at))
                                                    .size(10.5)
                                                    .color(text_muted()),
                                            );
                                        });
                                    });
                                });
                            });

                        let resp = card.response.interact(Sense::click());
                        if resp.hovered() && !is_selected {
                            // Hover previews the item immediately in the right inspector
                            self.selected_idx = idx;
                            ui.painter().rect_stroke(
                                card.response.rect,
                                CornerRadius::same(9),
                                Stroke::new(1.0_f32, bg_card_hover()),
                                egui::StrokeKind::Inside,
                            );
                        }
                        if resp.clicked() {
                            self.selected_idx = idx;
                            if self.config.single_click_paste {
                                clicked_paste = Some(idx);
                            } else {
                                self.copy_only_selected();
                            }
                        }
                        ui.add_space(5.0);
                    }
                });
            });

        clicked_paste
    }

    fn render_preview_pane(&mut self, ctx: &egui::Context, ui: &mut egui::Ui, height: f32) {
        let Some(entry) = self.entries.get(self.selected_idx).cloned() else {
            ui.centered_and_justified(|ui| {
                ui.label(RichText::new("Select an item to preview").color(text_muted()));
            });
            return;
        };

        let cat = entry.category();
        let cat_accent = category_color(cat);
        let preview_tex = if entry.kind == ClipKind::Image {
            self.get_or_load_preview(ctx, &entry)
        } else {
            None
        };

        let mut action_paste = false;
        let mut action_copy = false;
        let mut action_copy_ocr = false;
        let mut action_pin = false;
        let mut action_delete = false;

        ui.vertical(|ui| {
            ui.set_min_height(height);

            // Preview header badge
            ui.horizontal(|ui| {
                egui::Frame::new()
                    .fill(Color32::from_rgba_unmultiplied(
                        cat_accent.r(),
                        cat_accent.g(),
                        cat_accent.b(),
                        28,
                    ))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::symmetric(8, 3))
                    .show(ui, |ui| {
                        let name = match cat {
                            ClipCategory::Image => "SCREENSHOT",
                            ClipCategory::Url => "LINK / URL",
                            ClipCategory::Code => "CODE / COMMAND",
                            ClipCategory::ColorHex(_) => "COLOR HEX",
                            ClipCategory::Text => "TEXT",
                        };
                        ui.label(RichText::new(name).size(10.0).strong().color(cat_accent));
                    });

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(format_exact_time(entry.created_at))
                            .size(10.5)
                            .color(text_muted()),
                    );
                });
            });

            ui.add_space(10.0);

            // Preview body
            let body_height = (height - 132.0).max(120.0);
            ScrollArea::vertical()
                .id_salt("preview_body_scroll")
                .max_height(body_height)
                .auto_shrink([false, false])
                .show(ui, |ui| match entry.kind {
                    ClipKind::Image => {
                        if let Some((tex, size)) = preview_tex {
                            let max_w = ui.available_width().max(120.0);
                            let max_h = (body_height - 50.0).max(110.0);
                            let scale = (max_w / size.x).min(max_h / size.y).min(1.0);
                            let draw_size = size * scale;
                            ui.vertical_centered(|ui| {
                                let (rect, _) =
                                    ui.allocate_exact_size(draw_size, Sense::hover());
                                ui.painter().image(
                                    tex.id(),
                                    rect,
                                    Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                                    Color32::WHITE,
                                );
                                ui.painter().rect_stroke(
                                    rect,
                                    CornerRadius::same(8),
                                    Stroke::new(1.0_f32, border_window()),
                                    egui::StrokeKind::Inside,
                                );
                            });
                        }

                        if let Some(ocr) = entry.ocr_text.as_deref() {
                            if !ocr.trim().is_empty() {
                                let has_qr = ocr.contains("[QR]");
                                let section_title = if has_qr {
                                    "DECODED QR / OCR TEXT"
                                } else {
                                    "EXTRACTED OCR TEXT"
                                };
                                let copy_label = if has_qr {
                                    "Copy Decoded"
                                } else {
                                    "Copy OCR Text"
                                };
                                ui.add_space(10.0);
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(section_title)
                                            .size(9.5)
                                            .strong()
                                            .color(text_muted()),
                                    );
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new(copy_label)
                                                        .size(10.5)
                                                        .strong()
                                                        .color(accent()),
                                                )
                                                .fill(bg_card())
                                                .stroke(Stroke::new(1.0_f32, border_selected()))
                                                .corner_radius(CornerRadius::same(5)),
                                            )
                                            .clicked()
                                        {
                                            action_copy_ocr = true;
                                        }
                                    });
                                });
                                ui.add_space(4.0);
                                let wrap_chars = ((ui.available_width() - 20.0) / 7.2).max(24.0) as usize;
                                egui::Frame::new()
                                    .fill(bg_card())
                                    .stroke(Stroke::new(1.0_f32, border_subtle()))
                                    .corner_radius(CornerRadius::same(8))
                                    .inner_margin(Margin::same(8))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.label(
                                            RichText::new(rtl::shape_wrapped_for_display(ocr, wrap_chars))
                                                .size(12.0)
                                                .color(text_secondary()),
                                        );
                                    });
                            }
                        }
                    }
                    ClipKind::Text => {
                        let raw = entry.content_text.as_deref().unwrap_or("");
                        if let ClipCategory::ColorHex([r, g, b]) = cat {
                            let (swatch, _) = ui.allocate_exact_size(
                                Vec2::new(ui.available_width(), 92.0),
                                Sense::hover(),
                            );
                            ui.painter().rect_filled(
                                swatch,
                                CornerRadius::same(10),
                                Color32::from_rgb(r, g, b),
                            );
                            ui.painter().rect_stroke(
                                swatch,
                                CornerRadius::same(10),
                                Stroke::new(1.0_f32, border_window()),
                                egui::StrokeKind::Inside,
                            );
                            ui.add_space(10.0);
                            ui.label(
                                RichText::new(format!("{}   ·   rgb({r}, {g}, {b})", raw.trim()))
                                    .font(FontId::monospace(14.0))
                                    .color(text_primary()),
                            );
                        } else {
                            let font = match cat {
                                ClipCategory::Code | ClipCategory::Url => FontId::monospace(12.5),
                                _ => FontId::proportional(13.2),
                            };
                            let text_color = match cat {
                                ClipCategory::Url => cat_url(),
                                _ => text_primary(),
                            };
                            let wrap_chars = ((ui.available_width() - 24.0) / 7.4).max(24.0) as usize;
                            egui::Frame::new()
                                .fill(bg_card())
                                .stroke(Stroke::new(1.0_f32, border_subtle()))
                                .corner_radius(CornerRadius::same(8))
                                .inner_margin(Margin::same(10))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(rtl::shape_wrapped_for_display(
                                                raw,
                                                wrap_chars,
                                            ))
                                            .font(font)
                                            .color(text_color),
                                        )
                                        .wrap()
                                        .selectable(true),
                                    );
                                });
                        }
                    }
                });

            ui.add_space(10.0);

            // Compact metadata row
            ui.horizontal(|ui| {
                if let Some(app) = entry.source_app.as_deref() {
                    ui.label(RichText::new(app).size(11.0).color(text_muted()));
                    ui.label(RichText::new("·").size(11.0).color(text_muted()));
                }
                match entry.kind {
                    ClipKind::Image => {
                        if let (Some(w), Some(h)) = (entry.image_width, entry.image_height) {
                            ui.label(
                                RichText::new(format!("{w}×{h} px"))
                                    .size(11.0)
                                    .color(text_muted()),
                            );
                        }
                    }
                    ClipKind::Text => {
                        ui.label(
                            RichText::new(format!(
                                "{} chars · {} lines",
                                entry.char_count(),
                                entry.line_count()
                            ))
                            .size(11.0)
                            .color(text_muted()),
                        );
                    }
                }
            });

            ui.add_space(8.0);

            // Action buttons
            ui.horizontal(|ui| {
                let paste_btn = egui::Button::new(
                    RichText::new("Paste")
                        .size(12.0)
                        .strong()
                        .color(on_accent()),
                )
                .fill(accent())
                .stroke(Stroke::NONE)
                .corner_radius(CornerRadius::same(7));
                if ui.add_sized([88.0, 28.0], paste_btn).clicked() {
                    action_paste = true;
                }

                let copy_btn = egui::Button::new(
                    RichText::new("Copy").size(12.0).color(text_primary()),
                )
                .fill(bg_card())
                .stroke(Stroke::new(1.0_f32, border_window()))
                .corner_radius(CornerRadius::same(7));
                if ui.add_sized([60.0, 28.0], copy_btn).clicked() {
                    action_copy = true;
                }

                let pin_btn = egui::Button::new(
                    RichText::new(if entry.pinned { "Unpin" } else { "Pin" })
                        .size(12.0)
                        .color(if entry.pinned { accent() } else { text_secondary() }),
                )
                .fill(bg_card())
                .stroke(Stroke::new(1.0_f32, border_window()))
                .corner_radius(CornerRadius::same(7));
                if ui
                    .add_sized([52.0, 28.0], pin_btn)
                    .on_hover_text("Pin / Unpin (Ctrl+P)")
                    .clicked()
                {
                    action_pin = true;
                }

                let del_btn = egui::Button::new(
                    RichText::new("Delete").size(12.0).color(Color32::from_rgb(240, 118, 118)),
                )
                .fill(bg_card())
                .stroke(Stroke::new(1.0_f32, border_window()))
                .corner_radius(CornerRadius::same(7));
                if ui.add_sized([62.0, 28.0], del_btn).clicked() {
                    action_delete = true;
                }
            });
        });

        if action_paste {
            self.paste_selected(ctx);
        } else if action_copy_ocr {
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
        } else if action_copy {
            self.copy_only_selected();
        } else if action_pin {
            self.toggle_pin_selected();
        } else if action_delete {
            self.delete_selected();
        }
    }

    fn render_settings_panel(&mut self, ui: &mut egui::Ui) {
        ScrollArea::vertical()
            .id_salt("settings_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.label(
                    RichText::new("Settings")
                        .size(18.0)
                        .strong()
                        .color(text_primary()),
                );
                ui.add_space(3.0);
                ui.label(
                    RichText::new("100% offline. All changes apply immediately and save to config.json.")
                        .size(11.8)
                        .color(text_muted()),
                );
                ui.add_space(14.0);

                // 1) Hotkey selector card
                settings_card(ui, "GLOBAL SHORTCUT", |ui| {
                    ui.label(
                        RichText::new("Choose how you open Klipvoy from anywhere:")
                            .size(12.2)
                            .color(text_secondary()),
                    );
                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
                        for preset in HotkeySpec::presets() {
                            let active = self.config.hotkey.preset_id == preset.preset_id;
                            let btn_text = if preset.use_win_v_hook {
                                format!("{} (override Windows)", preset.label)
                            } else {
                                preset.label.clone()
                            };
                            let btn = egui::Button::new(
                                RichText::new(btn_text)
                                    .size(11.8)
                                    .strong()
                                    .color(if active { on_accent() } else { text_primary() }),
                            )
                            .fill(if active { accent() } else { bg_panel() })
                            .stroke(Stroke::new(
                                1.0_f32,
                                if active { accent() } else { border_window() },
                            ))
                            .corner_radius(CornerRadius::same(8));
                            if ui.add_sized([0.0, 30.0], btn).clicked() && !active {
                                self.config.hotkey = preset.clone();
                                self.paths.save_config(&self.config);
                                self.hotkey_controller.rebind(preset.clone());
                                self.set_status(format!("Hotkey switched to {}", preset.label));
                            }
                        }
                    });
                    ui.add_space(10.0);
                    // Free Key Recorder
                    ui.horizontal(|ui| {
                        let rec_label = if self.recording_hotkey {
                            "Press any Ctrl/Alt/Shift + key combo (Esc to cancel)..."
                        } else {
                            "Record Custom Shortcut"
                        };
                        let rec_btn = egui::Button::new(
                            RichText::new(rec_label)
                                .size(11.8)
                                .strong()
                                .color(if self.recording_hotkey {
                                    on_accent()
                                } else {
                                    accent()
                                }),
                        )
                        .fill(if self.recording_hotkey {
                            accent()
                        } else {
                            bg_panel()
                        })
                        .stroke(Stroke::new(1.0_f32, border_selected()))
                        .corner_radius(CornerRadius::same(7));
                        if ui.add_sized([0.0, 28.0], rec_btn).clicked() {
                            self.recording_hotkey = !self.recording_hotkey;
                        }
                        ui.label(
                            RichText::new(format!("Active: {}", self.config.hotkey.label))
                                .size(11.2)
                                .color(text_secondary()),
                        );
                    });

                    if self.recording_hotkey {
                        if let Some(captured) = capture_custom_hotkey(ui.ctx()) {
                            match captured {
                                Ok(spec) => {
                                    self.config.hotkey = spec.clone();
                                    self.paths.save_config(&self.config);
                                    self.hotkey_controller.rebind(spec.clone());
                                    self.recording_hotkey = false;
                                    self.set_status(format!("Custom hotkey set: {}", spec.label));
                                }
                                Err(msg) => {
                                    self.recording_hotkey = false;
                                    self.set_status(msg);
                                }
                            }
                        }
                    }

                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(
                            "Normal shortcuts use clean Win32 RegisterHotKey. Only Win+V enables the opt-in keyboard hook.",
                        )
                        .size(10.8)
                        .color(text_muted()),
                    );
                });

                ui.add_space(12.0);

                // 2) General & Behavior card
                settings_card(ui, "GENERAL & BEHAVIOR", |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Appearance:")
                                .size(12.2)
                                .color(text_secondary()),
                        );
                        ui.add_space(6.0);
                        for (label, mode) in [
                            ("System (Auto)", ThemeMode::System),
                            ("Dark", ThemeMode::Dark),
                            ("Light", ThemeMode::Light),
                        ] {
                            let active = self.config.theme == mode;
                            let btn = egui::Button::new(
                                RichText::new(label)
                                    .size(11.3)
                                    .strong()
                                    .color(if active { on_accent() } else { text_primary() }),
                            )
                            .fill(if active { accent() } else { bg_panel() })
                            .stroke(Stroke::new(
                                1.0_f32,
                                if active { accent() } else { border_window() },
                            ))
                            .corner_radius(CornerRadius::same(7));
                            if ui.add_sized([0.0, 26.0], btn).clicked() && !active {
                                self.config.theme = mode;
                                self.paths.save_config(&self.config);
                                self.apply_theme(ui.ctx(), true);
                                self.set_status(format!("Theme set to {label}"));
                            }
                        }
                    });
                    ui.add_space(8.0);
                    let mut startup = self.launch_at_startup;
                    if ui
                        .checkbox(
                            &mut startup,
                            RichText::new("Launch Klipvoy when Windows starts")
                                .size(12.3)
                                .color(text_primary()),
                        )
                        .changed()
                    {
                        match set_launch_at_startup(startup) {
                            Ok(()) => {
                                self.launch_at_startup = startup;
                                self.set_status(if startup {
                                    "Startup enabled"
                                } else {
                                    "Startup disabled"
                                });
                            }
                            Err(e) => self.set_status(e),
                        }
                    }

                    ui.add_space(4.0);
                    let mut paste_on_click = self.config.single_click_paste;
                    if ui
                        .checkbox(
                            &mut paste_on_click,
                            RichText::new("Single-click pastes immediately (like Win+V)")
                                .size(12.3)
                                .color(text_primary()),
                        )
                        .changed()
                    {
                        self.config.single_click_paste = paste_on_click;
                        self.paths.save_config(&self.config);
                    }

                    ui.add_space(4.0);
                    let mut is_paused = self.paused.load(Ordering::Relaxed);
                    let pause_color = if is_paused { accent_soft() } else { text_primary() };
                    if ui
                        .checkbox(
                            &mut is_paused,
                            RichText::new("Pause clipboard capture temporarily")
                                .size(12.3)
                                .color(pause_color),
                        )
                        .changed()
                    {
                        self.paused.store(is_paused, Ordering::Relaxed);
                        self.set_status(if is_paused {
                            "Capture paused"
                        } else {
                            "Capture resumed"
                        });
                    }
                });

                ui.add_space(12.0);

                // 3) Retention & Cleanup card
                settings_card(ui, "RETENTION & STORAGE", |ui| {
                    ui.label(
                        RichText::new("Auto-delete unpinned items older than:")
                            .size(12.2)
                            .color(text_secondary()),
                    );
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        for (label, val) in [
                            ("7 days", Some(7u32)),
                            ("30 days", Some(30u32)),
                            ("90 days", Some(90u32)),
                            ("Never", None),
                        ] {
                            let active = self.config.retention_days == val;
                            let btn = egui::Button::new(
                                RichText::new(label)
                                    .size(11.5)
                                    .strong()
                                    .color(if active { on_accent() } else { text_primary() }),
                            )
                            .fill(if active { accent() } else { bg_panel() })
                            .stroke(Stroke::new(
                                1.0_f32,
                                if active { accent() } else { border_window() },
                            ))
                            .corner_radius(CornerRadius::same(7));
                            if ui.add_sized([74.0, 26.0], btn).clicked() {
                                self.config.retention_days = val;
                                self.paths.save_config(&self.config);
                                if let Some(days) = val {
                                    let removed = self
                                        .storage
                                        .lock()
                                        .ok()
                                        .and_then(|s| s.prune_older_than_days(days).ok())
                                        .unwrap_or(0);
                                    self.set_status(format!(
                                        "Retention set to {days}d ({removed} expired removed)"
                                    ));
                                } else {
                                    self.set_status("Auto-delete disabled (Keep forever)");
                                }
                                self.refresh_entries();
                            }
                        }
                    });

                    ui.add_space(10.0);
                    ui.label(
                        RichText::new("Quick clear unpinned history:")
                            .size(12.0)
                            .color(text_secondary()),
                    );
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        let danger = Color32::from_rgb(240, 128, 128);
                        let now = Utc::now().timestamp_millis();
                        for (label, cutoff) in [
                            ("Last 1 hour", Some(now - 3_600_000)),
                            ("Last 24 hours", Some(now - 86_400_000)),
                            ("Last 7 days", Some(now - 7 * 86_400_000)),
                            ("All unpinned", None),
                        ] {
                            let btn = egui::Button::new(
                                RichText::new(label).size(11.3).color(danger),
                            )
                            .fill(bg_panel())
                            .stroke(Stroke::new(1.0_f32, border_window()))
                            .corner_radius(CornerRadius::same(7));
                            if ui.add_sized([0.0, 26.0], btn).clicked() {
                                if let Some(c) = cutoff {
                                    let removed = self
                                        .storage
                                        .lock()
                                        .ok()
                                        .and_then(|s| s.clear_since_ms(c).ok())
                                        .unwrap_or(0);
                                    self.thumbs.clear();
                                    self.previews.clear();
                                    self.set_status(format!("Removed {removed} items"));
                                    self.refresh_entries();
                                } else {
                                    self.clear_unpinned();
                                }
                            }
                        }
                    });

                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        let mb = self.storage_bytes as f64 / (1024.0 * 1024.0);
                        ui.label(
                            RichText::new(format!(
                                "Local disk usage: {:.2} MB  ·  {} items (pinned items are always kept)",
                                mb, self.total_count
                            ))
                            .size(11.0)
                            .color(text_muted()),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("Open Folder")
                                            .size(11.0)
                                            .color(text_secondary()),
                                    )
                                    .fill(bg_panel())
                                    .stroke(Stroke::new(1.0_f32, border_window()))
                                    .corner_radius(CornerRadius::same(6)),
                                )
                                .clicked()
                            {
                                open_in_shell(&self.paths.data_dir.to_string_lossy());
                            }
                        });
                    });
                });

                ui.add_space(12.0);

                // 4) Privacy & OCR card
                settings_card(ui, "PRIVACY & OCR", |ui| {
                    let mut ocr_on = self.config.enable_ocr;
                    if ui
                        .checkbox(
                            &mut ocr_on,
                            RichText::new("Run offline OCR on captured screenshots (Windows.Media.Ocr)")
                                .size(12.2)
                                .color(text_primary()),
                        )
                        .changed()
                    {
                        self.config.enable_ocr = ocr_on;
                        self.ocr_enabled.store(ocr_on, Ordering::Relaxed);
                        self.paths.save_config(&self.config);
                        self.set_status(if ocr_on {
                            "Offline OCR enabled"
                        } else {
                            "Offline OCR disabled"
                        });
                    }

                    ui.add_space(10.0);
                    ui.label(
                        RichText::new("Excluded apps (never recorded):")
                            .size(12.0)
                            .color(text_secondary()),
                    );
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        let resp = ui.add_sized(
                            [220.0, 26.0],
                            egui::TextEdit::singleline(&mut self.new_excluded_app)
                                .hint_text("e.g. mybank.exe"),
                        );
                        let add_clicked = ui
                            .add(
                                egui::Button::new(
                                    RichText::new("Add").size(11.5).color(on_accent()),
                                )
                                .fill(accent())
                                .corner_radius(CornerRadius::same(6)),
                            )
                            .clicked();
                        let enter_hit = resp.lost_focus()
                            && ui.input(|i| i.key_pressed(Key::Enter));
                        if add_clicked || enter_hit {
                            let val = self.new_excluded_app.trim().to_lowercase();
                            if !val.is_empty() && !self.config.excluded_apps.iter().any(|a| a == &val) {
                                self.config.excluded_apps.push(val.clone());
                                if let Ok(mut g) = self.excluded_apps_shared.lock() {
                                    *g = self.config.excluded_apps.clone();
                                }
                                self.paths.save_config(&self.config);
                                self.set_status(format!("Excluded {val}"));
                            }
                            self.new_excluded_app.clear();
                        }
                    });

                    ui.add_space(6.0);
                    let mut remove_idx: Option<usize> = None;
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                        for (idx, app_name) in self.config.excluded_apps.iter().enumerate() {
                            egui::Frame::new()
                                .fill(bg_panel())
                                .stroke(Stroke::new(1.0_f32, border_window()))
                                .corner_radius(CornerRadius::same(6))
                                .inner_margin(Margin::symmetric(7, 3))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 5.0;
                                        ui.label(
                                            RichText::new(app_name)
                                                .size(11.0)
                                                .color(text_secondary()),
                                        );
                                        if ui
                                            .small_button(
                                                RichText::new("×").size(11.0).color(text_muted()),
                                            )
                                            .clicked()
                                        {
                                            remove_idx = Some(idx);
                                        }
                                    });
                                });
                        }
                    });
                    if let Some(idx) = remove_idx {
                        let removed = self.config.excluded_apps.remove(idx);
                        if let Ok(mut g) = self.excluded_apps_shared.lock() {
                            *g = self.config.excluded_apps.clone();
                        }
                        self.paths.save_config(&self.config);
                        self.set_status(format!("Removed {removed}"));
                    }
                });

                ui.add_space(12.0);

                // 5) Manual Updates Link (ZERO background network requests!)
                settings_card(ui, "UPDATES & ABOUT", |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(
                                "Klipvoy v1.0.0 makes zero network calls. Checking for updates only opens GitHub in your browser.",
                            )
                            .size(11.5)
                            .color(text_secondary()),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("Check for Updates (Browser)")
                                            .size(11.5)
                                            .strong()
                                            .color(accent()),
                                    )
                                    .fill(bg_panel())
                                    .stroke(Stroke::new(1.0_f32, border_selected()))
                                    .corner_radius(CornerRadius::same(7)),
                                )
                                .clicked()
                            {
                                open_in_shell(GITHUB_RELEASES_URL);
                                self.set_status("Opened GitHub Releases link in browser");
                            }
                        });
                    });
                });

                ui.add_space(12.0);
            });
    }

    fn render_footer(&self, ui: &mut egui::Ui) {
        let y = ui.cursor().top();
        let x0 = ui.max_rect().left();
        let x1 = ui.max_rect().right();
        ui.painter()
            .line_segment([egui::pos2(x0, y), egui::pos2(x1, y)], Stroke::new(1.0_f32, border_subtle()));

        egui::Frame::new()
            .fill(bg_panel())
            .inner_margin(Margin::symmetric(16, 8))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    keycap_hint(ui, "Up/Down", "Move");
                    ui.add_space(10.0);
                    keycap_hint(ui, "Click / Enter", "Paste");
                    ui.add_space(10.0);
                    keycap_hint(ui, "Ctrl+P", "Pin");
                    ui.add_space(10.0);
                    keycap_hint(ui, "Shift+Del", "Delete");
                    ui.add_space(10.0);
                    keycap_hint(ui, "Esc", "Hide");

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new("Klipvoy · Native Rust")
                                .size(10.5)
                                .color(text_muted()),
                        );
                    });
                });
            });
    }
    fn apply_theme(&mut self, ctx: &egui::Context, force: bool) {
        let dark = match self.config.theme {
            ThemeMode::System => {
                // Never spawn reg.exe on every frame — throttle to at most once every 5s.
                let should_check = force
                    || self
                        .last_theme_check
                        .map(|t| t.elapsed() >= Duration::from_secs(5))
                        .unwrap_or(true);
                if !should_check {
                    return;
                }
                self.last_theme_check = Some(Instant::now());
                windows_prefers_dark_mode()
            }
            ThemeMode::Dark => true,
            ThemeMode::Light => false,
        };
        let prev = ACTIVE_DARK.swap(dark, Ordering::Relaxed);
        if prev != dark {
            let mut visuals = if dark {
                egui::Visuals::dark()
            } else {
                egui::Visuals::light()
            };
            visuals.panel_fill = bg_window();
            visuals.window_fill = bg_window();
            visuals.selection.bg_fill = bg_card_selected();
            visuals.selection.stroke = Stroke::new(1.0_f32, accent());
            ctx.set_visuals(visuals);
        }
    }
}

impl eframe::App for AmberClipApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.apply_theme(ctx, false);
        self.poll_background_events(ctx);

        if self.hide_pending.swap(false, Ordering::SeqCst) {
            self.was_focused = false;
            self.hide_popup(ctx, true);
            return;
        }

        if !self.visible.load(Ordering::SeqCst) {
            self.was_focused = false;
            return;
        }

        // Click outside window to hide (like Win+V / Spotlight / Raycast)
        let is_focused = ctx.input(|i| i.focused);
        let elapsed_since_show = self
            .shown_at
            .lock()
            .map(|t| t.elapsed())
            .unwrap_or_default();
        if self.was_focused
            && !is_focused
            && !self.show_settings
            && !self.recording_hotkey
            && elapsed_since_show > Duration::from_millis(250)
        {
            self.was_focused = false;
            self.hide_popup(ctx, false);
            return;
        }
        self.was_focused = is_focused;

        // Keyboard shortcuts inside palette (disabled while recording custom hotkey)
        let mut should_paste = false;
        let mut should_hide = false;
        let mut should_pin = false;
        let mut should_delete = false;
        if !self.recording_hotkey {
            ctx.input(|i| {
                if i.key_pressed(Key::Escape) {
                    should_hide = true;
                }
                if i.key_pressed(Key::ArrowDown) && !self.entries.is_empty() {
                    self.selected_idx = (self.selected_idx + 1).min(self.entries.len() - 1);
                }
                if i.key_pressed(Key::ArrowUp) {
                    self.selected_idx = self.selected_idx.saturating_sub(1);
                }
                if i.key_pressed(Key::Enter) {
                    should_paste = true;
                }
                if i.modifiers.ctrl && i.key_pressed(Key::P) {
                    should_pin = true;
                }
                if i.key_pressed(Key::Delete) && i.modifiers.shift {
                    should_delete = true;
                }
            });
        }

        if should_hide {
            self.hide_popup(ctx, true);
            return;
        }
        if should_pin {
            self.toggle_pin_selected();
        }
        if should_delete {
            self.delete_selected();
        }
        if should_paste {
            self.paste_selected(ctx);
            return;
        }

        let mut double_click_paste = None;

        egui::TopBottomPanel::top("amber_top")
            .frame(egui::Frame::new().fill(bg_window()).inner_margin(Margin::same(0)))
            .show(ctx, |ui| {
                self.render_top_bar(ctx, ui);
                self.render_filter_strip(ui);
            });

        if self.query != self.last_query || self.filter != self.last_filter {
            self.selected_idx = 0;
            self.refresh_entries();
        }

        egui::TopBottomPanel::bottom("amber_footer")
            .frame(egui::Frame::new().fill(bg_panel()).inner_margin(Margin::same(0)))
            .show(ctx, |ui| {
                self.render_footer(ui);
            });

        if self.show_settings {
            egui::CentralPanel::default()
                .frame(
                    egui::Frame::new()
                        .fill(bg_panel())
                        .inner_margin(Margin::same(22)),
                )
                .show(ctx, |ui| {
                    self.render_settings_panel(ui);
                });
            return;
        }

        let total_w = ctx.screen_rect().width();
        let left_w = (total_w * 0.54).clamp(280.0, 520.0);

        egui::SidePanel::left("amber_list_pane")
            .exact_width(left_w)
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(bg_window())
                    .inner_margin(Margin::symmetric(12, 4))
                    .stroke(Stroke::new(1.0_f32, border_subtle())),
            )
            .show(ctx, |ui| {
                let h = ui.available_height().max(160.0);
                double_click_paste = self.render_list_pane(ctx, ui, h);
            });

        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(bg_panel())
                    .inner_margin(Margin::same(14)),
            )
            .show(ctx, |ui| {
                let h = ui.available_height().max(160.0);
                self.render_preview_pane(ctx, ui, h);
            });

        if let Some(idx) = double_click_paste {
            self.selected_idx = idx;
            self.paste_selected(ctx);
        }
    }
}

fn capture_custom_hotkey(ctx: &egui::Context) -> Option<Result<HotkeySpec, String>> {
    let mut found: Option<Result<HotkeySpec, String>> = None;
    ctx.input(|i| {
        if i.key_pressed(Key::Escape) {
            found = Some(Err("Shortcut recording cancelled".to_string()));
            return;
        }
        let ctrl = i.modifiers.ctrl || i.modifiers.command;
        let shift = i.modifiers.shift;
        let alt = i.modifiers.alt;
        if !(ctrl || alt || shift) {
            return;
        }
        for ev in &i.events {
            if let egui::Event::Key {
                key,
                pressed: true,
                repeat: false,
                ..
            } = ev
            {
                let Some((vk, key_label)) = egui_key_to_win32_vk(*key) else {
                    continue;
                };
                // Guard against breaking essential OS editing shortcuts
                if ctrl && !alt && !shift && matches!(vk, 0x43 | 0x56 | 0x58 | 0x5A | 0x41) {
                    found = Some(Err(format!(
                        "Ctrl+{key_label} is reserved for editing — pick another combo"
                    )));
                    return;
                }
                if alt && !ctrl && !shift && vk == 0x73 {
                    found = Some(Err("Alt+F4 is reserved by Windows".to_string()));
                    return;
                }
                let mut parts = Vec::new();
                if ctrl {
                    parts.push("Ctrl");
                }
                if alt {
                    parts.push("Alt");
                }
                if shift {
                    parts.push("Shift");
                }
                parts.push(key_label);
                let label = parts.join("+");
                found = Some(Ok(HotkeySpec {
                    preset_id: "custom".to_string(),
                    label,
                    use_win_v_hook: false,
                    ctrl,
                    shift,
                    alt,
                    vk,
                }));
                return;
            }
        }
    });
    found
}

fn egui_key_to_win32_vk(key: Key) -> Option<(u32, &'static str)> {
    let pair = match key {
        Key::A => (0x41, "A"), Key::B => (0x42, "B"), Key::C => (0x43, "C"), Key::D => (0x44, "D"),
        Key::E => (0x45, "E"), Key::F => (0x46, "F"), Key::G => (0x47, "G"), Key::H => (0x48, "H"),
        Key::I => (0x49, "I"), Key::J => (0x4A, "J"), Key::K => (0x4B, "K"), Key::L => (0x4C, "L"),
        Key::M => (0x4D, "M"), Key::N => (0x4E, "N"), Key::O => (0x4F, "O"), Key::P => (0x50, "P"),
        Key::Q => (0x51, "Q"), Key::R => (0x52, "R"), Key::S => (0x53, "S"), Key::T => (0x54, "T"),
        Key::U => (0x55, "U"), Key::V => (0x56, "V"), Key::W => (0x57, "W"), Key::X => (0x58, "X"),
        Key::Y => (0x59, "Y"), Key::Z => (0x5A, "Z"),
        Key::Num0 => (0x30, "0"), Key::Num1 => (0x31, "1"), Key::Num2 => (0x32, "2"),
        Key::Num3 => (0x33, "3"), Key::Num4 => (0x34, "4"), Key::Num5 => (0x35, "5"),
        Key::Num6 => (0x36, "6"), Key::Num7 => (0x37, "7"), Key::Num8 => (0x38, "8"),
        Key::Num9 => (0x39, "9"),
        Key::Backtick => (0xC0, "`"),
        Key::Space => (0x20, "Space"),
        Key::F1 => (0x70, "F1"), Key::F2 => (0x71, "F2"), Key::F3 => (0x72, "F3"),
        Key::F4 => (0x73, "F4"), Key::F5 => (0x74, "F5"), Key::F6 => (0x75, "F6"),
        Key::F7 => (0x76, "F7"), Key::F8 => (0x77, "F8"), Key::F9 => (0x78, "F9"),
        Key::F10 => (0x79, "F10"), Key::F11 => (0x7A, "F11"), Key::F12 => (0x7B, "F12"),
        _ => return None,
    };
    Some(pair)
}

fn touch_lru(order: &mut VecDeque<i64>, id: i64) {
    order.retain(|x| *x != id);
    order.push_back(id);
}

fn settings_card(ui: &mut egui::Ui, title: &str, add_contents: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(bg_card())
        .stroke(Stroke::new(1.0_f32, border_subtle()))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(14))
        .show(ui, |ui| {
            ui.set_width((ui.available_width() - 4.0).max(160.0));
            ui.label(
                RichText::new(title)
                    .size(10.0)
                    .strong()
                    .color(accent_soft()),
            );
            ui.add_space(6.0);
            add_contents(ui);
        });
}

#[cfg(windows)]
fn open_in_shell(target: &str) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let _ = std::process::Command::new("cmd")
        .args(["/C", "start", "", target])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
}

#[cfg(not(windows))]
fn open_in_shell(_target: &str) {}

fn keycap_hint(ui: &mut egui::Ui, key: &str, label: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        egui::Frame::new()
            .fill(bg_keycap())
            .stroke(Stroke::new(1.0_f32, border_window()))
            .corner_radius(CornerRadius::same(4))
            .inner_margin(Margin::symmetric(5, 1))
            .show(ui, |ui| {
                ui.label(
                    RichText::new(key)
                        .size(10.0)
                        .strong()
                        .color(text_secondary()),
                );
            });
        ui.label(RichText::new(label).size(10.5).color(text_muted()));
    });
}

fn category_color(cat: ClipCategory) -> Color32 {
    match cat {
        ClipCategory::Image => cat_img(),
        ClipCategory::Url => cat_url(),
        ClipCategory::Code => cat_code(),
        ClipCategory::ColorHex([r, g, b]) => Color32::from_rgb(r, g, b),
        ClipCategory::Text => cat_txt(),
    }
}

fn configure_visuals(ctx: &egui::Context) {
    // Load Windows system font with full Persian/Arabic glyphs as fallback for BOTH
    // Proportional and Monospace families (eliminates □□□□ boxes).
    let mut fonts = egui::FontDefinitions::default();
    for (name, path) in [
        ("segoe_ui", "C:\\Windows\\Fonts\\segoeui.ttf"),
        ("tahoma", "C:\\Windows\\Fonts\\tahoma.ttf"),
    ] {
        if let Ok(bytes) = std::fs::read(path) {
            fonts
                .font_data
                .insert(name.to_owned(), Arc::new(egui::FontData::from_owned(bytes)));
            fonts
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .push(name.to_owned());
            fonts
                .families
                .entry(egui::FontFamily::Monospace)
                .or_default()
                .push(name.to_owned());
        }
    }
    ctx.set_fonts(fonts);

    let dark = windows_prefers_dark_mode();
    ACTIVE_DARK.store(dark, Ordering::Relaxed);
    let mut visuals = if dark { egui::Visuals::dark() } else { egui::Visuals::light() };
    visuals.panel_fill = bg_window();
    visuals.window_fill = bg_window();
    visuals.selection.bg_fill = Color32::from_rgb(86, 62, 22);
    visuals.selection.stroke = Stroke::new(1.0_f32, accent());
    ctx.set_visuals(visuals);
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

fn extract_win32_hwnd(_cc: &eframe::CreationContext<'_>) -> isize {
    #[cfg(windows)]
    unsafe {
        use windows::core::PCWSTR;
        use windows::Win32::UI::WindowsAndMessaging::FindWindowW;
        let title: Vec<u16> = "Klipvoy".encode_utf16().chain(std::iter::once(0)).collect();
        if let Ok(found) = FindWindowW(PCWSTR::null(), PCWSTR(title.as_ptr())) {
            if !found.0.is_null() {
                return found.0 as isize;
            }
        }
    }
    0
}

#[cfg(windows)]
fn native_get_window_pos(hwnd_raw: isize) -> Option<(i32, i32)> {
    if hwnd_raw == 0 {
        return None;
    }
    unsafe {
        use windows::Win32::Foundation::{HWND, RECT};
        use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;
        let hwnd = HWND(hwnd_raw as *mut _);
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_ok() {
            Some((rect.left, rect.top))
        } else {
            None
        }
    }
}

#[cfg(not(windows))]
fn native_get_window_pos(_hwnd_raw: isize) -> Option<(i32, i32)> {
    None
}

#[cfg(windows)]
fn native_show_and_focus_window(hwnd_raw: isize, saved_pos: Option<(i32, i32)>) {
    if hwnd_raw == 0 {
        return;
    }
    unsafe {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::{
            GetWindowLongW, SetForegroundWindow, SetWindowLongW, SetWindowPos, ShowWindow,
            GWL_EXSTYLE, HWND_TOPMOST, SWP_FRAMECHANGED, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW,
            SW_RESTORE, SW_SHOW, WS_EX_TRANSPARENT,
        };
        let hwnd = HWND(hwnd_raw as *mut _);
        // Remove click-through flag added when hiding
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE);
        if (ex & WS_EX_TRANSPARENT.0 as i32) != 0 {
            SetWindowLongW(hwnd, GWL_EXSTYLE, ex & !(WS_EX_TRANSPARENT.0 as i32));
        }
        let _ = ShowWindow(hwnd, SW_RESTORE);
        let _ = ShowWindow(hwnd, SW_SHOW);
        if let Some((x, y)) = saved_pos {
            let _ = SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                x,
                y,
                0,
                0,
                SWP_NOSIZE | SWP_SHOWWINDOW | SWP_FRAMECHANGED,
            );
        } else {
            let _ = SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW | SWP_FRAMECHANGED,
            );
        }
        let _ = SetForegroundWindow(hwnd);
    }
}

#[cfg(not(windows))]
fn native_show_and_focus_window(_hwnd_raw: isize, _saved_pos: Option<(i32, i32)>) {}

#[cfg(windows)]
fn native_cleanup_on_hide(hwnd_raw: isize) {
    unsafe {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
        use windows::Win32::UI::WindowsAndMessaging::{
            GetWindowLongW, SetWindowLongW, SetWindowPos, ShowWindow, GWL_EXSTYLE, HWND_BOTTOM,
            HWND_NOTOPMOST, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOSIZE, SW_HIDE,
            WS_EX_TRANSPARENT,
        };
        let _ = ReleaseCapture();
        if hwnd_raw != 0 {
            let hwnd = HWND(hwnd_raw as *mut _);
            // Make window completely transparent to hit-testing / mouse wheel while hidden
            let ex = GetWindowLongW(hwnd, GWL_EXSTYLE);
            SetWindowLongW(hwnd, GWL_EXSTYLE, ex | (WS_EX_TRANSPARENT.0 as i32));
            let _ = SetWindowPos(
                hwnd,
                HWND_NOTOPMOST,
                -32000,
                -32000,
                0,
                0,
                SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
            let _ = SetWindowPos(
                hwnd,
                HWND_BOTTOM,
                -32000,
                -32000,
                0,
                0,
                SWP_NOSIZE | SWP_NOACTIVATE,
            );
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }
}

#[cfg(not(windows))]
fn native_cleanup_on_hide(_hwnd_raw: isize) {}

#[allow(dead_code)]
#[cfg(windows)]
fn native_hide_window(hwnd_raw: isize) {
    if hwnd_raw == 0 {
        return;
    }
    unsafe {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_HIDE};
        let hwnd = HWND(hwnd_raw as *mut _);
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
}

#[cfg(not(windows))]
fn native_hide_window(_hwnd_raw: isize) {}

#[cfg(windows)]
fn native_close_window(hwnd_raw: isize) {
    if hwnd_raw == 0 {
        return;
    }
    unsafe {
        use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE};
        let hwnd = HWND(hwnd_raw as *mut _);
        let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
    }
}

#[cfg(not(windows))]
fn native_close_window(_hwnd_raw: isize) {}
