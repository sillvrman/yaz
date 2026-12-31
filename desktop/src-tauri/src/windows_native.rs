//! Windows-specific focus tracking, non-activating overlay presentation,
//! native UTF-16 clipboard copy, and Win32 SendInput Ctrl+V paste.

use std::ptr::{copy_nonoverlapping, null_mut};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalFree, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
    VK_CONTROL, VK_MENU, VK_SHIFT, VK_SPACE, VK_V,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowLongPtrW, GetWindowThreadProcessId, IsWindow,
    SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow, GWL_EXSTYLE, HWND_TOPMOST,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_SHOWNOACTIVATE, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
};

const CF_UNICODETEXT: u32 = 13;

static LAST_TARGET_HWND: AtomicIsize = AtomicIsize::new(0);

fn hwnd_pid(hwnd: HWND) -> u32 {
    if hwnd.is_null() {
        return 0;
    }
    let mut pid: u32 = 0;
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut pid);
    }
    pid
}

/// Records the currently focused external window before showing the overlay pill.
pub fn capture_target_window() {
    let my_pid = std::process::id();
    let hwnd = unsafe { GetForegroundWindow() };
    let pid = hwnd_pid(hwnd);
    if !hwnd.is_null() && pid != 0 && pid != my_pid {
        LAST_TARGET_HWND.store(hwnd as isize, Ordering::SeqCst);
        crate::log::line(&format!(
            "[focus] captured target hwnd={:?} pid={pid}",
            hwnd
        ));
    }
}

/// Shows the overlay window always-on-top WITHOUT stealing keyboard focus from the user's app.
pub fn show_overlay_without_activating(hwnd_raw: isize) {
    if hwnd_raw == 0 {
        return;
    }
    let hwnd = hwnd_raw as HWND;
    unsafe {
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let desired = ex_style
            | (WS_EX_NOACTIVATE as isize)
            | (WS_EX_TOPMOST as isize)
            | (WS_EX_TOOLWINDOW as isize);
        if desired != ex_style {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, desired);
        }
        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
}

/// Writes UTF-16 text directly to the Win32 clipboard (full Persian/RTL/Unicode support).
pub fn copy_to_clipboard(text: &str) -> Result<(), String> {
    let utf16: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let byte_len = utf16.len() * std::mem::size_of::<u16>();

    unsafe {
        let mut opened = false;
        for _ in 0..6 {
            if OpenClipboard(null_mut()) != 0 {
                opened = true;
                break;
            }
            thread::sleep(Duration::from_millis(15));
        }
        if !opened {
            return Err("Failed to open Windows clipboard".into());
        }

        if EmptyClipboard() == 0 {
            CloseClipboard();
            return Err("Failed to empty Windows clipboard".into());
        }

        let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len);
        if hmem.is_null() {
            CloseClipboard();
            return Err("GlobalAlloc failed for clipboard".into());
        }

        let dst = GlobalLock(hmem) as *mut u16;
        if dst.is_null() {
            GlobalFree(hmem);
            CloseClipboard();
            return Err("GlobalLock failed for clipboard".into());
        }

        copy_nonoverlapping(utf16.as_ptr(), dst, utf16.len());
        GlobalUnlock(hmem);

        if SetClipboardData(CF_UNICODETEXT, hmem).is_null() {
            GlobalFree(hmem);
            CloseClipboard();
            return Err("SetClipboardData failed".into());
        }

        CloseClipboard();
    }

    Ok(())
}

fn key_is_down(vk: u16) -> bool {
    unsafe { (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0 }
}

fn restore_target_focus_and_wait() {
    let my_pid = std::process::id();
    let target_raw = LAST_TARGET_HWND.load(Ordering::SeqCst);
    let target = target_raw as HWND;

    let current = unsafe { GetForegroundWindow() };
    if hwnd_pid(current) == my_pid && !target.is_null() && unsafe { IsWindow(target) } != 0 {
        unsafe {
            SetForegroundWindow(target);
        }
        crate::log::line(&format!("[focus] reactivated target hwnd={:?}", target));
    }

    // Wait until our own process is no longer the foreground window.
    let deadline = Instant::now() + Duration::from_millis(350);
    while Instant::now() < deadline {
        let fg = unsafe { GetForegroundWindow() };
        let fg_pid = hwnd_pid(fg);
        if fg_pid != 0 && fg_pid != my_pid {
            break;
        }
        thread::sleep(Duration::from_millis(15));
    }

    // Wait briefly if shortcut keys (Space / Alt / Shift) are still physically held.
    let key_deadline = Instant::now() + Duration::from_millis(250);
    while Instant::now() < key_deadline {
        if !key_is_down(VK_SPACE) && !key_is_down(VK_MENU) && !key_is_down(VK_SHIFT) {
            break;
        }
        thread::sleep(Duration::from_millis(15));
    }

    thread::sleep(Duration::from_millis(40));
}

fn make_key_input(vk: u16, key_up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if key_up { KEYEVENTF_KEYUP } else { 0 },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// Simulates Ctrl+V via Win32 SendInput directly into the focused control.
pub fn send_ctrl_v() -> Result<(), String> {
    restore_target_focus_and_wait();

    let down = [make_key_input(VK_CONTROL, false), make_key_input(VK_V, false)];
    let up = [make_key_input(VK_V, true), make_key_input(VK_CONTROL, true)];
    let input_size = std::mem::size_of::<INPUT>() as i32;

    unsafe {
        let sent_down = SendInput(down.len() as u32, down.as_ptr(), input_size);
        thread::sleep(Duration::from_millis(25));
        let sent_up = SendInput(up.len() as u32, up.as_ptr(), input_size);
        if sent_down != down.len() as u32 || sent_up != up.len() as u32 {
            return Err("SendInput failed to deliver Ctrl+V (text was copied to clipboard)".into());
        }
    }

    Ok(())
}
