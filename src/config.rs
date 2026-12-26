use std::fs;
use std::path::PathBuf;

use directories::ProjectDirs;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotkeySpec {
    /// "alt_v", "alt_grave", "ctrl_shift_v", "ctrl_alt_v", or "win_v"
    pub preset_id: String,
    pub label: String,
    pub use_win_v_hook: bool,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub vk: u32,
}

impl HotkeySpec {
    pub fn presets() -> Vec<HotkeySpec> {
        vec![
            Self::alt_v(),
            Self::alt_grave(),
            Self::ctrl_shift_v(),
            Self::ctrl_alt_v(),
            Self::win_v(),
        ]
    }

    pub fn alt_v() -> Self {
        Self {
            preset_id: "alt_v".to_string(),
            label: "Alt+V".to_string(),
            use_win_v_hook: false,
            ctrl: false,
            shift: false,
            alt: true,
            vk: 0x56, // 'V'
        }
    }

    pub fn alt_grave() -> Self {
        Self {
            preset_id: "alt_grave".to_string(),
            label: "Alt+`".to_string(),
            use_win_v_hook: false,
            ctrl: false,
            shift: false,
            alt: true,
            vk: 0xC0, // VK_OEM_3 (` ~)
        }
    }

    pub fn ctrl_shift_v() -> Self {
        Self {
            preset_id: "ctrl_shift_v".to_string(),
            label: "Ctrl+Shift+V".to_string(),
            use_win_v_hook: false,
            ctrl: true,
            shift: true,
            alt: false,
            vk: 0x56, // 'V'
        }
    }

    pub fn ctrl_alt_v() -> Self {
        Self {
            preset_id: "ctrl_alt_v".to_string(),
            label: "Ctrl+Alt+V".to_string(),
            use_win_v_hook: false,
            ctrl: true,
            shift: false,
            alt: true,
            vk: 0x56, // 'V'
        }
    }

    pub fn win_v() -> Self {
        Self {
            preset_id: "win_v".to_string(),
            label: "Win+V".to_string(),
            use_win_v_hook: true,
            ctrl: false,
            shift: false,
            alt: false,
            vk: 0x56, // 'V'
        }
    }
}

impl Default for HotkeySpec {
    fn default() -> Self {
        Self::alt_v()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    System,
    Dark,
    Light,
}

impl Default for ThemeMode {
    fn default() -> Self {
        Self::System
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    /// UI theme mode (`system` follows Windows Dark/Light automatically).
    pub theme: ThemeMode,
    /// Maximum unpinned items kept in history.
    pub max_items: usize,
    /// Automatically delete unpinned items older than this many days (`None` = keep forever).
    pub retention_days: Option<u32>,
    /// Skip text items larger than this size in bytes.
    pub max_text_bytes: usize,
    /// Skip image items larger than this size in bytes (PNG encoded).
    pub max_image_bytes: usize,
    /// Executable names (lowercase) whose clipboard writes are never recorded.
    pub excluded_apps: Vec<String>,
    /// Whether offline OCR runs automatically on newly captured screenshots.
    pub enable_ocr: bool,
    /// True = single-click pastes immediately (like Win+V); False = single-click copies only.
    pub single_click_paste: bool,
    /// Global hotkey preset / custom binding.
    pub hotkey: HotkeySpec,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            theme: ThemeMode::System,
            max_items: 2000,
            retention_days: Some(30),
            max_text_bytes: 512 * 1024,        // 512 KB
            max_image_bytes: 16 * 1024 * 1024, // 16 MB
            excluded_apps: vec![
                "keepass.exe".to_string(),
                "keepassxc.exe".to_string(),
                "bitwarden.exe".to_string(),
                "1password.exe".to_string(),
                "lastpass.exe".to_string(),
                "dashlane.exe".to_string(),
                "enpass.exe".to_string(),
                "nordpass.exe".to_string(),
                "protonpass.exe".to_string(),
                "roboform.exe".to_string(),
            ],
            enable_ocr: true,
            single_click_paste: true,
            hotkey: HotkeySpec::default(),
        }
    }
}

/// Placeholder GitHub Releases URL opened in the user's browser on manual click.
/// Zero network requests are ever made inside Klipvoy itself.
pub const GITHUB_RELEASES_URL: &str = "https://github.com/0003-team/klipvoy/releases";

/// Reads Windows' `AppsUseLightTheme` registry value (`true` = Dark mode, `false` = Light mode).
#[cfg(windows)]
pub fn windows_prefers_dark_mode() -> bool {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let Ok(out) = std::process::Command::new("reg")
        .args([
            "query",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
            "/v",
            "AppsUseLightTheme",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    else {
        return true;
    };
    let stdout = String::from_utf8_lossy(&out.stdout);
    !stdout.contains("0x1")
}

#[cfg(not(windows))]
pub fn windows_prefers_dark_mode() -> bool {
    true
}

#[cfg(windows)]
pub fn is_launch_at_startup_enabled() -> bool {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    std::process::Command::new("reg")
        .args([
            "query",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
            "/v",
            "Klipvoy",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

#[cfg(not(windows))]
pub fn is_launch_at_startup_enabled() -> bool {
    false
}

#[cfg(windows)]
pub fn set_launch_at_startup(enabled: bool) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let status = if enabled {
        let exe = std::env::current_exe()
            .map_err(|e| format!("Could not resolve current executable path: {e}"))?;
        let quoted = format!("\"{}\"", exe.to_string_lossy());
        std::process::Command::new("reg")
            .args([
                "add",
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
                "/v",
                "Klipvoy",
                "/t",
                "REG_SZ",
                "/d",
                &quoted,
                "/f",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .map_err(|e| format!("Failed to update startup entry: {e}"))?
    } else {
        std::process::Command::new("reg")
            .args([
                "delete",
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
                "/v",
                "Klipvoy",
                "/f",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .map_err(|e| format!("Failed to remove startup entry: {e}"))?
    };

    if status.success() || !enabled {
        Ok(())
    } else {
        Err("Windows registry update failed".to_string())
    }
}

#[cfg(not(windows))]
pub fn set_launch_at_startup(_enabled: bool) -> Result<(), String> {
    Ok(())
}

#[derive(Clone)]
pub struct AppPaths {
    pub data_dir: PathBuf,
    pub db_path: PathBuf,
    pub key_path: PathBuf,
    pub images_dir: PathBuf,
    pub config_path: PathBuf,
}

impl AppPaths {
    pub fn init() -> Result<Self, String> {
        let proj = ProjectDirs::from("com", "Klipvoy", "Klipvoy")
            .ok_or_else(|| "Could not resolve local application data directory".to_string())?;
        let data_dir = proj.data_local_dir().to_path_buf();
        let images_dir = data_dir.join("images");
        let db_path = data_dir.join("klipvoy.db");
        let key_path = data_dir.join("vault.key");
        let config_path = data_dir.join("config.json");

        fs::create_dir_all(&images_dir)
            .map_err(|e| format!("Failed to create images directory: {e}"))?;

        Ok(Self {
            data_dir,
            db_path,
            key_path,
            images_dir,
            config_path,
        })
    }

    pub fn load_config(&self) -> AppConfig {
        if let Ok(raw) = fs::read_to_string(&self.config_path) {
            if let Ok(cfg) = serde_json::from_str::<AppConfig>(&raw) {
                return cfg;
            }
        }
        let cfg = AppConfig::default();
        self.save_config(&cfg);
        cfg
    }

    pub fn save_config(&self, cfg: &AppConfig) {
        if let Ok(json) = serde_json::to_string_pretty(cfg) {
            let _ = fs::write(&self.config_path, json);
        }
    }
}
