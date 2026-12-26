#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod clipboard;
mod config;
mod crypto;
mod hotkey;
mod models;
mod ocr;
mod privacy;
mod rtl;
mod storage;
mod ui;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use crossbeam_channel::unbounded;
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIconBuilder};

use crate::clipboard::ClipboardEvent;
use crate::config::AppPaths;
use crate::hotkey::HotkeyController;
use crate::storage::Storage;
use crate::ui::{AmberClipApp, TrayMenuIds};

fn main() -> eframe::Result<()> {
    env_logger::init();

    let paths = AppPaths::init().expect("Failed to initialize Klipvoy data directory");
    let config = paths.load_config();
    let vault = crypto::Vault::load_or_create(&paths.key_path)
        .expect("Failed to initialize local DPAPI + AES-256-GCM vault");
    let storage = Arc::new(Mutex::new(
        Storage::open(
            &paths.db_path,
            paths.images_dir.clone(),
            config.max_items,
            vault,
        )
        .expect("Failed to open Klipvoy SQLite database"),
    ));

    // Apply time-based retention on startup (always preserves Pinned items)
    if let Some(days) = config.retention_days {
        if let Ok(store) = storage.lock() {
            let _ = store.prune_older_than_days(days);
        }
    }

    let ignore_next_clipboard = Arc::new(AtomicBool::new(false));
    let paused = Arc::new(AtomicBool::new(false));
    let excluded_apps = Arc::new(Mutex::new(config.excluded_apps.clone()));
    let ocr_enabled = Arc::new(AtomicBool::new(config.enable_ocr));
    let running = Arc::new(AtomicBool::new(true));

    // Channels
    let (clip_tx, clip_rx) = unbounded::<ClipboardEvent>();
    let (db_dirty_tx, db_dirty_rx) = unbounded::<()>();
    let (ocr_tx, ocr_rx) = unbounded::<(i64, std::path::PathBuf)>();

    // Background clipboard watcher
    clipboard::spawn_watcher(
        clip_tx,
        config.clone(),
        Arc::clone(&ignore_next_clipboard),
        Arc::clone(&paused),
        Arc::clone(&excluded_apps),
        Arc::clone(&running),
    );

    // Background SQLite writer
    {
        let storage_writer = Arc::clone(&storage);
        let dirty_tx = db_dirty_tx.clone();
        let ocr_flag = Arc::clone(&ocr_enabled);
        thread::spawn(move || {
            while let Ok(evt) = clip_rx.recv() {
                match evt {
                    ClipboardEvent::Text { text, source_app } => {
                        if let Ok(store) = storage_writer.lock() {
                            if store.insert_text(&text, source_app.as_deref()).is_ok() {
                                let _ = dirty_tx.send(());
                            }
                        }
                    }
                    ClipboardEvent::Image {
                        png_bytes,
                        width,
                        height,
                        source_app,
                    } => {
                        let inserted = if let Ok(store) = storage_writer.lock() {
                            store
                                .insert_image(&png_bytes, width, height, source_app.as_deref())
                                .ok()
                        } else {
                            None
                        };
                        if let Some((id, path, is_new)) = inserted {
                            let _ = dirty_tx.send(());
                            if ocr_flag.load(Ordering::Relaxed) && is_new {
                                let _ = ocr_tx.send((id, path));
                            }
                        }
                    }
                }
            }
        });
    }

    // Background offline OCR + QR worker (runs on decrypted in-memory bytes)
    {
        let storage_ocr = Arc::clone(&storage);
        let dirty_tx = db_dirty_tx.clone();
        thread::spawn(move || {
            while let Ok((id, path)) = ocr_rx.recv() {
                let decrypted = storage_ocr
                    .lock()
                    .ok()
                    .and_then(|s| s.read_image_bytes(&path).ok());
                let Some(bytes) = decrypted else {
                    continue;
                };
                if let Ok(text) = ocr::recognize_image_bytes(&bytes) {
                    if !text.is_empty() {
                        if let Ok(store) = storage_ocr.lock() {
                            if store.update_ocr_text(id, &text).is_ok() {
                                let _ = dirty_tx.send(());
                            }
                        }
                    }
                }
            }
        });
    }

    // Dynamic native Win32 hotkey engine (supports presets + opt-in Win+V override)
    let (hotkey_tx, hotkey_rx) = unbounded::<()>();
    let (hotkey_controller, hotkey_label, hotkey_warning) =
        HotkeyController::start(config.hotkey.clone(), hotkey_tx, Arc::clone(&running));

    // System tray icon + menu
    let tray_menu = Menu::new();
    let show_label = format!("Open Klipvoy ({hotkey_label})");
    let show_item = MenuItem::new(show_label, true, None);
    let clear_item = MenuItem::new("Clear Unpinned History", true, None);
    let quit_item = MenuItem::new("Quit", true, None);
    let _ = tray_menu.append(&show_item);
    let _ = tray_menu.append(&clear_item);
    let _ = tray_menu.append(&PredefinedMenuItem::separator());
    let _ = tray_menu.append(&quit_item);

    let tray_ids = TrayMenuIds {
        show_id: show_item.id().0.clone(),
        clear_id: clear_item.id().0.clone(),
        quit_id: quit_item.id().0.clone(),
    };
    let tray_menu_rx = MenuEvent::receiver().clone();

    let tray_icon = TrayIconBuilder::new()
        .with_menu(Box::new(tray_menu))
        .with_tooltip("Klipvoy — Local Clipboard Memory")
        .with_icon(build_klipvoy_tray_icon())
        .build()
        .expect("Failed to create system tray icon");

    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Klipvoy")
            .with_inner_size([840.0, 540.0])
            .with_min_inner_size([680.0, 440.0])
            .with_icon(Arc::new(build_window_icon()))
            .with_taskbar(false)
            .with_always_on_top()
            .with_decorations(false)
            .with_transparent(true)
            .with_resizable(true),
        ..Default::default()
    };

    eframe::run_native(
        "Klipvoy",
        native_options,
        Box::new(move |cc| {
            Ok(Box::new(AmberClipApp::new(
                cc,
                storage,
                paths,
                config,
                hotkey_controller,
                ignore_next_clipboard,
                paused,
                excluded_apps,
                ocr_enabled,
                running,
                tray_icon,
                hotkey_rx,
                hotkey_warning,
                tray_menu_rx,
                tray_ids,
                db_dirty_rx,
            )))
        }),
    )
}

fn build_klipvoy_tray_icon() -> Icon {
    let bytes = include_bytes!("../assets/klipvoy.png");
    let img = image::load_from_memory(bytes)
        .expect("Failed to decode assets/klipvoy.png")
        .resize_exact(32, 32, image::imageops::FilterType::Lanczos3)
        .to_rgba8();
    let (w, h) = img.dimensions();
    Icon::from_rgba(img.into_raw(), w, h).expect("Failed to create tray icon bitmap")
}

fn build_window_icon() -> egui::IconData {
    let bytes = include_bytes!("../assets/klipvoy.png");
    let img = image::load_from_memory(bytes)
        .expect("Failed to decode assets/klipvoy.png")
        .resize_exact(64, 64, image::imageops::FilterType::Lanczos3)
        .to_rgba8();
    let (width, height) = img.dimensions();
    egui::IconData {
        rgba: img.into_raw(),
        width,
        height,
    }
}
