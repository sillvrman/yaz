//! Cross-platform text injection into the currently focused app.
//! Copies UTF-8/UTF-16 text (preserving Persian/RTL safely) and simulates Paste (Cmd+V / Ctrl+V).

#[cfg(target_os = "macos")]
use std::io::Write;
#[cfg(target_os = "macos")]
use std::process::{Command, Stdio};

pub fn copy_to_clipboard(text: &str) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let mut child = Command::new("pbcopy")
            .env("LANG", "en_US.UTF-8")
            .env("LC_ALL", "en_US.UTF-8")
            .stdin(Stdio::piped())
            .spawn()
            .map_err(|e| format!("Failed to launch pbcopy: {e}"))?;
        if let Some(stdin) = child.stdin.as_mut() {
            stdin
                .write_all(text.as_bytes())
                .map_err(|e| format!("Failed writing to pbcopy: {e}"))?;
        }
        let status = child
            .wait()
            .map_err(|e| format!("pbcopy wait failed: {e}"))?;
        if !status.success() {
            return Err("pbcopy exited with an error".into());
        }
        return Ok(());
    }

    #[cfg(target_os = "windows")]
    {
        return crate::windows_native::copy_to_clipboard(text);
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = text;
        Err("Clipboard copy is only implemented for macOS and Windows.".into())
    }
}

pub fn inject_text(text: &str) -> Result<(), String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(());
    }

    copy_to_clipboard(trimmed)?;
    crate::log::line(&format!(
        "[inject] copied {} bytes to clipboard",
        trimmed.len()
    ));

    #[cfg(target_os = "macos")]
    {
        let res = crate::macos::send_cmd_v();
        match &res {
            Ok(()) => crate::log::line("[inject] CGEvent Cmd+V sent successfully"),
            Err(err) => crate::log::line(&format!("[inject] {err}")),
        }
        return res;
    }

    #[cfg(target_os = "windows")]
    {
        let res = crate::windows_native::send_ctrl_v();
        match &res {
            Ok(()) => crate::log::line("[inject] SendInput Ctrl+V sent successfully"),
            Err(err) => crate::log::line(&format!("[inject] {err}")),
        }
        return res;
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        Err("Text injection is only implemented for macOS and Windows.".into())
    }
}
