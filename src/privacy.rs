//! Privacy checks so AmberClip never records passwords or explicitly private clipboard items.

#[cfg(windows)]
pub mod win {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::path::Path;

    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, HGLOBAL, HWND};
    use windows::Win32::System::DataExchange::{
        GetClipboardData, GetClipboardOwner, IsClipboardFormatAvailable, RegisterClipboardFormatW,
    };
    use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;

    fn wide_null(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn read_dword_format(name: &str) -> Option<u32> {
        unsafe {
            let wide = wide_null(name);
            let fmt = RegisterClipboardFormatW(PCWSTR(wide.as_ptr()));
            if fmt == 0 || IsClipboardFormatAvailable(fmt).is_err() {
                return None;
            }
            let handle = GetClipboardData(fmt).ok()?;
            let hglobal = HGLOBAL(handle.0);
            let ptr = GlobalLock(hglobal) as *const u32;
            if ptr.is_null() {
                return None;
            }
            let val = *ptr;
            let _ = GlobalUnlock(hglobal);
            Some(val)
        }
    }

    /// Returns true if the current clipboard payload is marked private/excluded.
    /// Must be called while the clipboard is open.
    pub fn is_clipboard_marked_private() -> bool {
        unsafe {
            // Standard format used by KeePass / Bitwarden / 1Password
            let viewer_ignore = wide_null("Clipboard Viewer Ignore");
            let fmt_ignore = RegisterClipboardFormatW(PCWSTR(viewer_ignore.as_ptr()));
            if fmt_ignore != 0 && IsClipboardFormatAvailable(fmt_ignore).is_ok() {
                return true;
            }

            // Windows 10/11 privacy hint: presence means do not monitor/process
            let exclude_monitor = wide_null("ExcludeClipboardContentFromMonitorProcessing");
            let fmt_exclude = RegisterClipboardFormatW(PCWSTR(exclude_monitor.as_ptr()));
            if fmt_exclude != 0 && IsClipboardFormatAvailable(fmt_exclude).is_ok() {
                return true;
            }
        }

        // Windows 10/11 history flag: DWORD == 0 means explicitly do NOT save in history
        if let Some(can_include) = read_dword_format("CanIncludeInHistory") {
            if can_include == 0 {
                return true;
            }
        }

        false
    }

    /// Best-effort executable name (lowercase) of the window that owns the clipboard.
    pub fn clipboard_owner_exe_name() -> Option<String> {
        unsafe {
            let hwnd: HWND = GetClipboardOwner().ok()?;
            if hwnd.0.is_null() {
                return None;
            }
            exe_name_for_hwnd(hwnd)
        }
    }

    pub fn exe_name_for_hwnd(hwnd: HWND) -> Option<String> {
        unsafe {
            let mut pid: u32 = 0;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid == 0 {
                return None;
            }
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
            let mut buf = vec![0u16; 1024];
            let mut size = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(
                process,
                PROCESS_NAME_WIN32,
                windows::core::PWSTR(buf.as_mut_ptr()),
                &mut size,
            );
            let _ = CloseHandle(process);
            if ok.is_err() || size == 0 {
                return None;
            }
            let os = OsString::from_wide(&buf[..size as usize]);
            Path::new(&os)
                .file_name()
                .map(|n| n.to_string_lossy().to_lowercase())
        }
    }
}

pub fn is_excluded_app(source_app: Option<&str>, excluded: &[String]) -> bool {
    let Some(app) = source_app else {
        return false;
    };
    let app_lower = app.to_lowercase();
    excluded.iter().any(|e| e.to_lowercase() == app_lower)
}
