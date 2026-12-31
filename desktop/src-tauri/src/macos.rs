//! macOS-specific focus tracking, non-activating overlay presentation, and reliable CGEvent paste.

use block2::RcBlock;
use objc2::msg_send;
use objc2::runtime::{AnyClass, Bool};
use objc2_app_kit::{
    NSApplicationActivationOptions, NSRunningApplication, NSWindow, NSWindowCollectionBehavior,
    NSWorkspace,
};
use std::ffi::c_void;
use std::sync::atomic::{AtomicI32, Ordering};
use std::thread;
use std::time::{Duration, Instant};

static LAST_TARGET_PID: AtomicI32 = AtomicI32::new(0);

const K_CG_HID_EVENT_TAP: u32 = 0;
const K_CG_EVENT_SOURCE_STATE_PRIVATE: i32 = -1;
const K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION: i32 = 0;
const K_CG_EVENT_FLAG_MASK_COMMAND: u64 = 1 << 20;
const K_VK_ANSI_V: u16 = 9;
const K_VK_SPACE: u16 = 49;
const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGEventSourceCreate(state_id: i32) -> *mut c_void;
    fn CGEventSourceKeyState(state_id: i32, key: u16) -> bool;
    fn CGEventCreateKeyboardEvent(
        source: *const c_void,
        virtual_key: u16,
        key_down: bool,
    ) -> *mut c_void;
    fn CGEventSetFlags(event: *mut c_void, flags: u64);
    fn CGEventPost(tap: u32, event: *mut c_void);
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRelease(cf: *const c_void);
    static kCFBooleanTrue: *const c_void;
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
    fn CFDictionaryCreate(
        allocator: *const c_void,
        keys: *const *const c_void,
        values: *const *const c_void,
        num_values: isize,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> *const c_void;
    fn CFStringCreateWithCString(
        alloc: *const c_void,
        c_str: *const i8,
        encoding: u32,
    ) -> *const c_void;
}

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXIsProcessTrustedWithOptions(options: *const c_void) -> bool;
}

#[link(name = "AVFoundation", kind = "framework")]
extern "C" {
    static AVMediaTypeAudio: *const c_void;
}

/// Returns "granted", "denied", or "not_determined" for macOS microphone access.
pub fn microphone_permission_status() -> &'static str {
    let Some(cls) = AnyClass::get(c"AVCaptureDevice") else {
        crate::log::line("[perm] AVCaptureDevice class not found");
        return "not_determined";
    };
    let status: isize = unsafe {
        let media = AVMediaTypeAudio;
        msg_send![cls, authorizationStatusForMediaType: media]
    };
    match status {
        3 => "granted",        // AVAuthorizationStatusAuthorized
        1 | 2 => "denied",     // Restricted / Denied
        _ => "not_determined", // NotDetermined
    }
}

/// Triggers the official macOS AVFoundation microphone permission dialog if not yet decided,
/// or opens System Settings → Privacy → Microphone if previously denied.
pub fn request_microphone_permission() -> Result<String, String> {
    let current = microphone_permission_status();
    crate::log::line(&format!("[perm] request_microphone_permission current={current}"));
    match current {
        "granted" => Ok("granted".into()),
        "denied" => {
            std::process::Command::new("open")
                .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone")
                .spawn()
                .map_err(|e| format!("Failed to open Microphone Settings: {e}"))?;
            Ok("denied".into())
        }
        _ => {
            if let Some(cls) = AnyClass::get(c"AVCaptureDevice") {
                let (tx, rx) = std::sync::mpsc::channel::<bool>();
                let block = RcBlock::new(move |granted: Bool| {
                    let _ = tx.send(granted.as_bool());
                });
                unsafe {
                    let media = AVMediaTypeAudio;
                    let _: () = msg_send![
                        cls,
                        requestAccessForMediaType: media,
                        completionHandler: &*block
                    ];
                }
                let granted = rx.recv_timeout(Duration::from_secs(60)).unwrap_or(false);
                crate::log::line(&format!("[perm] AVFoundation mic prompt result granted={granted}"));
            }
            Ok(microphone_permission_status().into())
        }
    }
}

pub fn is_accessibility_trusted() -> bool {
    unsafe { AXIsProcessTrusted() }
}

pub fn request_accessibility_permission() -> Result<bool, String> {
    let trusted = prompt_accessibility_if_needed();
    if !trusted {
        let _ = std::process::Command::new("open")
            .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility")
            .spawn();
    }
    Ok(trusted)
}

fn frontmost_app_info() -> Option<(i32, String)> {
    let workspace = NSWorkspace::sharedWorkspace();
    let app = workspace.frontmostApplication()?;
    let pid = app.processIdentifier();
    let name = app
        .localizedName()
        .map(|s| s.to_string())
        .unwrap_or_else(|| "unknown".into());
    Some((pid, name))
}

/// Records the currently frontmost external application so we can restore focus to it
/// reliably before pasting, even if the user clicks the overlay's ✓ button.
pub fn capture_target_app() {
    let my_pid = std::process::id() as i32;
    if let Some((pid, name)) = frontmost_app_info() {
        if pid != my_pid && pid > 0 {
            LAST_TARGET_PID.store(pid, Ordering::SeqCst);
            crate::log::line(&format!("[focus] captured target app pid={pid} name='{name}'"));
        }
    }
}

/// Shows the overlay NSWindow on top of all spaces without activating Yaz or stealing focus.
/// Must be called on the main thread.
pub fn show_overlay_without_activating(ns_window_ptr: *mut c_void) {
    if ns_window_ptr.is_null() {
        return;
    }
    unsafe {
        let win: &NSWindow = &*(ns_window_ptr as *const NSWindow);
        // Floating level above regular apps and fullscreen spaces
        win.setLevel(25); // NSStatusWindowLevel
        win.setHidesOnDeactivate(false);
        win.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::Stationary,
        );
        win.orderFrontRegardless();
    }
}

/// Ensures the previously focused external application is actually frontmost before Cmd+V.
pub fn restore_target_focus_and_wait() {
    let my_pid = std::process::id() as i32;
    let target_pid = LAST_TARGET_PID.load(Ordering::SeqCst);

    let current_pid = frontmost_app_info().map(|(p, _)| p).unwrap_or(0);
    if current_pid == my_pid && target_pid > 0 {
        if let Some(target_app) =
            NSRunningApplication::runningApplicationWithProcessIdentifier(target_pid)
        {
            #[allow(deprecated)]
            let ok = target_app
                .activateWithOptions(NSApplicationActivationOptions::ActivateIgnoringOtherApps);
            crate::log::line(&format!(
                "[focus] reactivating target pid={target_pid} ok={ok}"
            ));
        }
    }

    // Wait until Yaz is no longer frontmost (and target app has regained focus).
    let deadline = Instant::now() + Duration::from_millis(450);
    while Instant::now() < deadline {
        if let Some((pid, _)) = frontmost_app_info() {
            if pid != my_pid && (target_pid <= 0 || pid == target_pid) {
                break;
            }
        }
        thread::sleep(Duration::from_millis(15));
    }

    // Wait until Space key is released if user stopped via Cmd+Space so it doesn't collide.
    let key_deadline = Instant::now() + Duration::from_millis(250);
    while Instant::now() < key_deadline {
        let space_down = unsafe {
            CGEventSourceKeyState(K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION, K_VK_SPACE)
        };
        if !space_down {
            break;
        }
        thread::sleep(Duration::from_millis(15));
    }

    // Small settle delay for the target app's text input responder.
    thread::sleep(Duration::from_millis(50));

    if let Some((pid, name)) = frontmost_app_info() {
        crate::log::line(&format!(
            "[focus] frontmost right before paste: pid={pid} name='{name}'"
        ));
    }
}

pub fn prompt_accessibility_if_needed() -> bool {
    unsafe {
        if AXIsProcessTrusted() {
            return true;
        }
        let key = CFStringCreateWithCString(
            std::ptr::null(),
            c"AXTrustedCheckOptionPrompt".as_ptr(),
            K_CF_STRING_ENCODING_UTF8,
        );
        let keys = [key];
        let values = [kCFBooleanTrue];
        let dict = CFDictionaryCreate(
            std::ptr::null(),
            keys.as_ptr(),
            values.as_ptr(),
            1,
            &kCFTypeDictionaryKeyCallBacks,
            &kCFTypeDictionaryValueCallBacks,
        );
        let trusted = AXIsProcessTrustedWithOptions(dict);
        if !dict.is_null() {
            CFRelease(dict);
        }
        if !key.is_null() {
            CFRelease(key);
        }
        trusted
    }
}

pub fn send_cmd_v() -> Result<(), String> {
    if !prompt_accessibility_if_needed() {
        return Err(
            "برای Paste خودکار، در System Settings → Privacy & Security → Accessibility تیک Yaz را فعال کنید. (متن در کلیپ‌بورد کپی شد)"
                .into(),
        );
    }

    restore_target_focus_and_wait();

    unsafe {
        let source = CGEventSourceCreate(K_CG_EVENT_SOURCE_STATE_PRIVATE);
        let down = CGEventCreateKeyboardEvent(source, K_VK_ANSI_V, true);
        if down.is_null() {
            if !source.is_null() {
                CFRelease(source);
            }
            return Err("Failed to create key-down CGEvent".into());
        }
        CGEventSetFlags(down, K_CG_EVENT_FLAG_MASK_COMMAND);
        CGEventPost(K_CG_HID_EVENT_TAP, down);
        CFRelease(down);

        thread::sleep(Duration::from_millis(25));

        let up = CGEventCreateKeyboardEvent(source, K_VK_ANSI_V, false);
        if !up.is_null() {
            CGEventSetFlags(up, K_CG_EVENT_FLAG_MASK_COMMAND);
            CGEventPost(K_CG_HID_EVENT_TAP, up);
            CFRelease(up);
        }
        if !source.is_null() {
            CFRelease(source);
        }
    }
    Ok(())
}
