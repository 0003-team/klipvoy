<p align="center">
  <img src="assets/klipvoy.png" alt="Klipvoy Logo" width="112" />
</p>

<h1 align="center">Klipvoy</h1>

<p align="center">
  <strong>Fast, 100% offline, privacy-first clipboard &amp; screenshot memory for Windows.</strong><br/>
  Built in pure native Rust — zero Electron, zero Tauri, zero WebView2, zero telemetry.
</p>

<p align="center">
  <img src="https://img.shields.io/badge/release-v1.0.0-6366F1?style=flat-square" alt="v1.0.0" />
  <img src="https://img.shields.io/badge/platform-Windows%2010%20%2F%2011-0ea5e9?style=flat-square" alt="Windows" />
  <img src="https://img.shields.io/badge/encryption-AES--256--GCM%20%2B%20DPAPI-10b981?style=flat-square" alt="Encrypted" />
  <img src="https://img.shields.io/badge/network-0%20requests%20(offline)-10b981?style=flat-square" alt="Offline" />
  <img src="https://img.shields.io/badge/license-MIT-64748b?style=flat-square" alt="MIT License" />
</p>

---

## Screenshots

| Dark Mode | Light Mode |
| :---: | :---: |
| ![Klipvoy Dark Mode](assets/preview-dark.jpg) | ![Klipvoy Light Mode](assets/preview-light.jpg) |

## Why Klipvoy?

- **Encrypted at Rest (`AES-256-GCM` + Windows DPAPI):** A random 256-bit master key is protected with Windows DPAPI (`vault.key`, bound to your Windows user account). Copied text, OCR/QR results, and screenshots (`images/*.enc`) are encrypted on disk, with no plaintext FTS table left behind.
- **100% Offline & Zero Telemetry:** No cloud sync, no background update pings, no analytics. Everything stays strictly on your PC inside `%LOCALAPPDATA%\Klipvoy\`.
- **Search Text & Screenshots Instantly:** Fast in-memory search across decrypted copied text and offline OCR / QR payloads extracted from screenshots (`Windows.Media.Ocr` + `rqrr`).
- **One-Click `Copy OCR Text` & Offline QR Code Decoder:** Pull plain text or decoded QR payloads directly out of any captured screenshot from the live preview pane.
- **Privacy-First by Default:** Respects Windows clipboard privacy hints (`Clipboard Viewer Ignore`, `ExcludeClipboardContentFromMonitorProcessing`, `CanIncludeInHistory == 0`) and ignores known password managers (KeePass, KeePassXC, Bitwarden, 1Password, Dashlane, LastPass, Enpass, NordPass, ProtonPass, RoboForm). You can also add/remove custom `.exe` exclusions right in Settings.
- **Customizable Global Hotkey (including optional `Win+V`):** Pick from `Alt+V`, `Alt+\``, `Ctrl+Shift+V`, `Ctrl+Alt+V`, opt-in `Win+V` override, or record your own custom shortcut live without restarting.
- **Adaptive Dark / Light Theme:** Automatically follows Windows' Dark/Light mode (`AppsUseLightTheme`), with manual `System / Dark / Light` override in Settings.
- **Smart Content Recognition:** Color-coded badges for `IMG`, `URL`, `CMD` (monospace preview), `HEX` (with live color swatch!), and `TXT`.
- **Time-Based Retention & Cleanup:** Auto-expire unpinned items older than `7 / 30 / 90 days` (or keep forever), plus quick clear for the last `1 hour`, `24 hours`, `7 days`, or `All unpinned`. Pinned items are always preserved.
- **Pure Native Rust:** Single compact executable (~6.3 MB), `0%` idle CPU when hidden in the System Tray, bounded LRU image texture caches, and zero browser runtime overhead.

## Keyboard Shortcuts

| Action | Shortcut |
|---|---|
| Open / hide Klipvoy | `Alt+V` (default, customizable in Settings) |
| Navigate items | `↑` / `↓` (or hover with mouse) |
| Paste immediately | Single-click (configurable) or `Enter` |
| Pin / unpin selected item | `Ctrl+P` |
| Delete selected item | `Shift+Delete` |
| Hide to system tray | `Esc` |

## Settings Overview

- **Global Shortcut:** Presets (`Alt+V`, `Alt+\``, `Ctrl+Shift+V`, `Ctrl+Alt+V`, opt-in `Win+V` hook) + live **Record Custom Shortcut**
- **General & Behavior:** `System / Dark / Light` theme, `Launch at startup`, `Single-click pastes immediately`, `Pause capture`
- **Retention & Storage:** Auto-delete unpinned items (`7 / 30 / 90 days / Never`), quick clear (`1h / 24h / 7d / All unpinned`), live disk usage readout, `Open Folder`
- **Privacy & OCR:** Toggle offline `Windows.Media.Ocr`, editable excluded `.exe` list
- **Updates:** Manual browser-only button (zero network requests inside the app)

## Download

Grab the latest pre-built Windows binary from [GitHub Releases](https://github.com/0003-team/klipvoy/releases).

> **Windows SmartScreen note:** Pre-release binaries are unsigned (no paid code-signing certificate yet), so Windows may show *"Windows protected your PC"*. Release executables are built transparently via GitHub Actions directly from this public source code — or you can build it yourself below.

## Build from Source (Windows)

```powershell
# With Rust stable installed (MSVC or GNU + MinGW-w64)
cargo build --release
```

Output executable: `target\release\klipvoy.exe`

*(Note: If you build with `x86_64-pc-windows-gnu` and your project path contains an apostrophe like `project's`, set `target-dir` to a plain path such as `C:\klipvoy_target` in your local `.cargo/config.toml`.)*

## Roadmap

- [x] **Encryption at rest** (`AES-256-GCM` with key protected by Windows DPAPI)
- [x] **Portable MSVC `.ico` resource embedding** (via `winresource` in `build.rs` for GitHub Actions builds)
- [x] **Bounded LRU texture cache** for flat memory usage across large screenshot histories
- [ ] **Secret Guard** (detect accidentally copied API keys/JWTs from terminals or browsers with 1-click mask/delete)
- [ ] **1D Barcode support** (`EAN-13`, `Code128` alongside QR codes)
- [ ] **Full HarfBuzz/BiDi shaping** for complex multi-line RTL (Persian/Arabic) text

## License

MIT — see [LICENSE](LICENSE).
