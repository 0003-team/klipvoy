//! Dynamic native Win32 hotkey engine.
//! - Normal combos (`Alt+V`, `Alt+\``, `Ctrl+Shift+V`, `Ctrl+Alt+V`) use clean `RegisterHotKey`.
//! - Opt-in `Win+V` override uses a dedicated `WH_KEYBOARD_LL` hook so Windows' built-in
//!   Clipboard History does not open.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread;

use crossbeam_channel::{unbounded, Sender};

use crate::config::HotkeySpec;

static HOOK_TX: OnceLock<Sender<()>> = OnceLock::new();
static HOOK_WIN_V_ACTIVE: AtomicBool = AtomicBool::new(false);

pub struct HotkeyController {
    #[cfg(windows)]
    thread_id: u32,
    pending_rebind_tx: Sender<HotkeySpec>,
}

impl HotkeyController {
    pub fn start(
        initial: HotkeySpec,
        event_tx: Sender<()>,
        running: Arc<AtomicBool>,
    ) -> (Self, String, Option<String>) {
        let fallback_label = initial.label.clone();
        let _ = HOOK_TX.set(event_tx.clone());
        let (rebind_tx, rebind_rx) = unbounded::<HotkeySpec>();
        let (ready_tx, ready_rx) = unbounded::<(u32, String, Option<String>)>();

        thread::spawn(move || {
            #[cfg(windows)]
            unsafe {
                use windows::Win32::Foundation::HWND;
                use windows::Win32::System::Threading::GetCurrentThreadId;
                use windows::Win32::UI::Input::KeyboardAndMouse::{
                    RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL,
                    MOD_NOREPEAT, MOD_SHIFT,
                };
                use windows::Win32::UI::WindowsAndMessaging::{
                    CallNextHookEx, DispatchMessageW, GetMessageW, SetWindowsHookExW,
                    TranslateMessage, UnhookWindowsHookEx, KBDLLHOOKSTRUCT, MSG, WH_KEYBOARD_LL,
                    WM_APP, WM_HOTKEY, WM_KEYDOWN, WM_SYSKEYDOWN,
                };
                use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};

                const HK_ID: i32 = 0x4142;
                const WM_REBIND: u32 = WM_APP + 17;

                let tid = GetCurrentThreadId();
                let mut current_registered = false;
                let mut hook_handle = None;

                let apply_spec = |spec: &HotkeySpec,
                                  cur_reg: &mut bool,
                                  cur_hook: &mut Option<windows::Win32::UI::WindowsAndMessaging::HHOOK>|
                 -> (String, Option<String>) {
                    // Tear down previous binding cleanly
                    if *cur_reg {
                        let _ = UnregisterHotKey(HWND(std::ptr::null_mut()), HK_ID);
                        *cur_reg = false;
                    }
                    HOOK_WIN_V_ACTIVE.store(false, Ordering::SeqCst);
                    if let Some(h) = cur_hook.take() {
                        let _ = UnhookWindowsHookEx(h);
                    }

                    if spec.use_win_v_hook {
                        extern "system" fn ll_keyboard_proc(
                            n_code: i32,
                            w_param: WPARAM,
                            l_param: LPARAM,
                        ) -> LRESULT {
                            unsafe {
                                if n_code >= 0
                                    && HOOK_WIN_V_ACTIVE.load(Ordering::Relaxed)
                                    && (w_param.0 as u32 == WM_KEYDOWN
                                        || w_param.0 as u32 == WM_SYSKEYDOWN)
                                {
                                    let kb = *(l_param.0 as *const KBDLLHOOKSTRUCT);
                                    if kb.vkCode == 0x56 {
                                        let lwin = windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(0x5B) as u16 & 0x8000 != 0;
                                        let rwin = windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(0x5C) as u16 & 0x8000 != 0;
                                        if lwin || rwin {
                                            if let Some(tx) = HOOK_TX.get() {
                                                let _ = tx.send(());
                                            }
                                            // Swallow Win+V so Windows' default clipboard doesn't open
                                            return LRESULT(1);
                                        }
                                    }
                                }
                                CallNextHookEx(None, n_code, w_param, l_param)
                            }
                        }

                        match SetWindowsHookExW(WH_KEYBOARD_LL, Some(ll_keyboard_proc), None, 0) {
                            Ok(h) => {
                                *cur_hook = Some(h);
                                HOOK_WIN_V_ACTIVE.store(true, Ordering::SeqCst);
                                (spec.label.clone(), None)
                            }
                            Err(e) => (
                                "Hotkey error".to_string(),
                                Some(format!("Win+V hook failed: {e}")),
                            ),
                        }
                    } else {
                        let mut mods = MOD_NOREPEAT.0;
                        if spec.ctrl {
                            mods |= MOD_CONTROL.0;
                        }
                        if spec.shift {
                            mods |= MOD_SHIFT.0;
                        }
                        if spec.alt {
                            mods |= MOD_ALT.0;
                        }
                        match RegisterHotKey(
                            HWND(std::ptr::null_mut()),
                            HK_ID,
                            HOT_KEY_MODIFIERS(mods),
                            spec.vk,
                        ) {
                            Ok(()) => {
                                *cur_reg = true;
                                (spec.label.clone(), None)
                            }
                            Err(_) => (
                                spec.label.clone(),
                                Some(format!("{} is busy in another app", spec.label)),
                            ),
                        }
                    }
                };

                let (label, warning) = apply_spec(&initial, &mut current_registered, &mut hook_handle);
                let _ = ready_tx.send((tid, label, warning));

                let mut msg = MSG::default();
                while running.load(Ordering::Relaxed) {
                    let ret = GetMessageW(&mut msg, HWND(std::ptr::null_mut()), 0, 0);
                    if ret.0 <= 0 {
                        break;
                    }
                    if msg.message == WM_HOTKEY && msg.wParam.0 as i32 == HK_ID {
                        let _ = event_tx.send(());
                    } else if msg.message == WM_REBIND {
                        while let Ok(new_spec) = rebind_rx.try_recv() {
                            let (_lbl, _warn) =
                                apply_spec(&new_spec, &mut current_registered, &mut hook_handle);
                        }
                    } else {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }

                if current_registered {
                    let _ = UnregisterHotKey(HWND(std::ptr::null_mut()), HK_ID);
                }
                HOOK_WIN_V_ACTIVE.store(false, Ordering::SeqCst);
                if let Some(h) = hook_handle.take() {
                    let _ = UnhookWindowsHookEx(h);
                }
            }

            #[cfg(not(windows))]
            let _ = ready_tx.send((0, initial.label, None));
        });

        let (thread_id, label, warning) = ready_rx
            .recv()
            .unwrap_or_else(|_| (0, fallback_label, None));

        (
            Self {
                #[cfg(windows)]
                thread_id,
                pending_rebind_tx: rebind_tx,
            },
            label,
            warning,
        )
    }

    pub fn rebind(&self, spec: HotkeySpec) {
        let _ = self.pending_rebind_tx.send(spec);
        #[cfg(windows)]
        unsafe {
            use windows::Win32::Foundation::{LPARAM, WPARAM};
            use windows::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_APP};
            const WM_REBIND: u32 = WM_APP + 17;
            if self.thread_id != 0 {
                let _ = PostThreadMessageW(self.thread_id, WM_REBIND, WPARAM(0), LPARAM(0));
            }
        }
    }
}
