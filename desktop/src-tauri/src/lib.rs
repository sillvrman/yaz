mod audio;
mod engine;
mod injector;
mod log;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows_native;
mod models;
mod store;

use audio::AudioCapture;
use engine::{TinyAsrWorker, TranscriptUpdate, WorkerCmd};
use serde::Serialize;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use store::{get_settings, load_settings, persist_settings, save_settings, SettingsState};
use tauri::menu::{Menu, MenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, State};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};

pub struct DictationState {
    audio: Mutex<AudioCapture>,
    worker: TinyAsrWorker,
    last_status: Mutex<TranscriptUpdate>,
    in_transition: AtomicBool,
}

impl DictationState {
    fn new(app: AppHandle) -> Self {
        Self {
            audio: Mutex::new(AudioCapture::default()),
            worker: TinyAsrWorker::spawn(app),
            last_status: Mutex::new(TranscriptUpdate::idle()),
            in_transition: AtomicBool::new(false),
        }
    }

    fn try_begin_transition(&self) -> Option<TransitionGuard<'_>> {
        if self
            .in_transition
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            Some(TransitionGuard(&self.in_transition))
        } else {
            None
        }
    }
}

struct TransitionGuard<'a>(&'a AtomicBool);

impl Drop for TransitionGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn show_main_window(app: &AppHandle) {
    let app_handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(window) = app_handle.get_webview_window("main") {
            let _ = window.show();
            let _ = window.unminimize();
            let _ = window.set_focus();
        }
    });
}

fn show_overlay_window(app: &AppHandle) {
    #[cfg(target_os = "macos")]
    macos::capture_target_app();
    #[cfg(target_os = "windows")]
    windows_native::capture_target_window();

    let app_handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(main) = app_handle.get_webview_window("main") {
            let _ = main.hide();
        }
        let Some(overlay) = app_handle.get_webview_window("overlay") else {
            return;
        };

        if let Ok(Some(monitor)) = overlay.primary_monitor() {
            let mon_size = monitor.size();
            let mon_pos = monitor.position();
            let scale = monitor.scale_factor();
            let win_w = (440.0 * scale) as i32;
            let win_h = (116.0 * scale) as i32;
            let x = mon_pos.x + (mon_size.width as i32 - win_w) / 2;
            let y = mon_pos.y + mon_size.height as i32 - win_h - (88.0 * scale) as i32;
            let _ = overlay.set_position(PhysicalPosition::new(x, y));
        }

        #[cfg(target_os = "macos")]
        {
            if let Ok(ns_win) = overlay.ns_window() {
                macos::show_overlay_without_activating(ns_win);
                return;
            }
        }

        #[cfg(target_os = "windows")]
        {
            if let Ok(hwnd) = overlay.hwnd() {
                windows_native::show_overlay_without_activating(hwnd.0 as isize);
                return;
            }
        }

        let _ = overlay.set_always_on_top(true);
        let _ = overlay.show();
    });
}

fn hide_overlay_window(app: &AppHandle, hide_app_on_macos: bool) {
    let app_handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(overlay) = app_handle.get_webview_window("overlay") {
            let _ = overlay.hide();
        }
        if hide_app_on_macos {
            #[cfg(target_os = "macos")]
            {
                let _ = app_handle.hide();
            }
        }
    });
}

fn emit_idle_error(app: &AppHandle, err: String) {
    let _ = app.emit(
        "dictation-update",
        TranscriptUpdate {
            state: "idle".into(),
            committed_text: String::new(),
            preview_text: String::new(),
            full_text: String::new(),
            last_error: Some(err),
        },
    );
}

fn start_dictation_inner(
    app: &AppHandle,
    settings_state: &SettingsState,
    dictation: &DictationState,
) -> Result<TranscriptUpdate, String> {
    let settings = settings_state.settings.lock().expect("settings lock").clone();
    let Some(paths) = models::resolve_model(app, &settings.selected_model_id)? else {
        return Err(format!(
            "Model '{}' is not downloaded yet. Click Download first.",
            settings.selected_model_id
        ));
    };

    let _ = app.emit("mic-level", 0.0_f32);
    let initial_status = TranscriptUpdate {
        state: "recording".into(),
        committed_text: String::new(),
        preview_text: String::new(),
        full_text: String::new(),
        last_error: None,
    };
    let _ = app.emit("dictation-update", initial_status.clone());

    dictation.worker.start_session(
        settings.selected_model_id.clone(),
        paths.asr_path,
        paths.vad_path,
        settings.num_threads as usize,
        settings.language_code.clone(),
    )?;

    let worker_tx = dictation.worker.sender();
    let on_chunk: Arc<dyn Fn(Vec<f32>) + Send + Sync> = Arc::new(move |chunk: Vec<f32>| {
        let _ = worker_tx.send(WorkerCmd::PushAudio(chunk));
    });

    let app_for_level = app.clone();
    let on_level: Arc<dyn Fn(f32) + Send + Sync> = Arc::new(move |level: f32| {
        let _ = app_for_level.emit("mic-level", level);
    });

    if let Err(err) = dictation
        .audio
        .lock()
        .expect("audio lock")
        .start(on_chunk, on_level)
    {
        dictation.worker.cancel_session();
        return Err(err);
    }

    *dictation.last_status.lock().expect("status lock") = initial_status.clone();
    Ok(initial_status)
}

fn stop_dictation_inner(
    app: &AppHandle,
    settings_state: &SettingsState,
    dictation: &DictationState,
    paste_result: bool,
    from_click: bool,
) -> Result<TranscriptUpdate, String> {
    // Dispatched to the main thread while this function runs on a background thread,
    // so macOS hides the overlay & yields focus immediately without being blocked.
    hide_overlay_window(app, paste_result && from_click);

    dictation.audio.lock().expect("audio lock").stop();
    let mut update = dictation.worker.finish_session()?;

    let text = update.full_text.trim().to_string();
    if paste_result && !text.is_empty() {
        let settings = settings_state.settings.lock().expect("settings lock").clone();
        if settings.auto_paste {
            if let Err(err) = injector::inject_text(&text) {
                log::line(&format!("[inject] error: {err}"));
                update.last_error = Some(err);
            }
        } else if settings.auto_copy {
            let _ = injector::copy_to_clipboard(&text);
        }
    }

    *dictation.last_status.lock().expect("status lock") = update.clone();
    Ok(update)
}

fn handle_global_shortcut_trigger(app: &AppHandle) {
    let app_handle = app.clone();
    thread::spawn(move || {
        let settings_state = app_handle.state::<SettingsState>();
        let dictation = app_handle.state::<DictationState>();
        let Some(_guard) = dictation.try_begin_transition() else {
            log::line("[shortcut] ignored overlapping trigger");
            return;
        };
        let is_running = dictation.audio.lock().expect("audio lock").is_running();
        log::line(&format!("[shortcut] pressed is_running={is_running}"));

        if is_running {
            if let Err(err) =
                stop_dictation_inner(&app_handle, &settings_state, &dictation, true, false)
            {
                emit_idle_error(&app_handle, err);
            }
        } else {
            show_overlay_window(&app_handle);
            if let Err(err) = start_dictation_inner(&app_handle, &settings_state, &dictation) {
                emit_idle_error(&app_handle, err);
                hide_overlay_window(&app_handle, false);
                show_main_window(&app_handle);
            }
        }
    });
}

fn register_shortcut(app: &AppHandle, hotkey: &str) -> Result<(), String> {
    let shortcut = Shortcut::from_str(hotkey.trim())
        .map_err(|e| format!("Invalid shortcut '{hotkey}': {e}"))?;

    let gs = app.global_shortcut();
    let _ = gs.unregister_all();

    let app_handle = app.clone();
    gs.on_shortcut(shortcut, move |_app, _shortcut, event| {
        if event.state() == ShortcutState::Pressed {
            handle_global_shortcut_trigger(&app_handle);
        }
    })
    .map_err(|e| format!("Could not register shortcut '{hotkey}': {e}"))?;

    Ok(())
}

#[tauri::command]
fn set_hotkey(
    app: AppHandle,
    settings_state: State<'_, SettingsState>,
    hotkey: String,
) -> Result<String, String> {
    let trimmed = hotkey.trim().to_string();
    register_shortcut(&app, &trimmed)?;

    let mut settings = settings_state.settings.lock().expect("settings lock");
    settings.hotkey = trimmed.clone();
    persist_settings(&app, &settings)?;
    log::line(&format!("[shortcut] updated: {trimmed}"));
    Ok(trimmed)
}

#[tauri::command]
fn trigger_overlay(app: AppHandle) {
    handle_global_shortcut_trigger(&app);
}

#[tauri::command]
async fn cancel_dictation(app: AppHandle) {
    let _ = tauri::async_runtime::spawn_blocking(move || {
        let dictation = app.state::<DictationState>();
        let Some(_guard) = dictation.try_begin_transition() else {
            return;
        };
        hide_overlay_window(&app, true);
        dictation.audio.lock().expect("audio lock").stop();
        dictation.worker.cancel_session();
        *dictation.last_status.lock().expect("status lock") = TranscriptUpdate::idle();
    })
    .await;
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionsStatus {
    pub platform: &'static str,
    pub microphone: String,
    pub accessibility: bool,
}

#[tauri::command]
fn get_permissions_status() -> PermissionsStatus {
    #[cfg(target_os = "macos")]
    {
        return PermissionsStatus {
            platform: "macos",
            microphone: macos::microphone_permission_status().into(),
            accessibility: macos::is_accessibility_trusted(),
        };
    }
    #[cfg(target_os = "windows")]
    {
        return PermissionsStatus {
            platform: "windows",
            microphone: "granted".into(),
            accessibility: true,
        };
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        PermissionsStatus {
            platform: "other",
            microphone: "granted".into(),
            accessibility: true,
        }
    }
}

#[tauri::command]
async fn request_mic_permission() -> Result<String, String> {
    #[cfg(target_os = "macos")]
    {
        return tauri::async_runtime::spawn_blocking(macos::request_microphone_permission)
            .await
            .map_err(|e| format!("Mic permission task failed: {e}"))?;
    }
    #[cfg(not(target_os = "macos"))]
    {
        Ok("granted".into())
    }
}

#[tauri::command]
fn request_accessibility_permission() -> Result<bool, String> {
    #[cfg(target_os = "macos")]
    {
        return macos::request_accessibility_permission();
    }
    #[cfg(not(target_os = "macos"))]
    {
        Ok(true)
    }
}

#[tauri::command]
fn open_mic_settings() -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone")
            .spawn()
            .map_err(|e| format!("Failed to open System Settings: {e}"))?;
        return Ok(());
    }
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("cmd")
            .args(["/C", "start", "ms-settings:privacy-microphone"])
            .spawn()
            .map_err(|e| format!("Failed to open Windows Settings: {e}"))?;
        return Ok(());
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        Err("Not supported on this platform".into())
    }
}

#[tauri::command]
fn open_accessibility_settings() -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility")
            .spawn()
            .map_err(|e| format!("Failed to open System Settings: {e}"))?;
        return Ok(());
    }
    #[cfg(not(target_os = "macos"))]
    {
        Ok(())
    }
}

#[tauri::command]
fn get_installed_models(app: AppHandle) -> Result<Vec<String>, String> {
    models::installed_model_ids(&app)
}

#[tauri::command]
async fn download_model(app: AppHandle, model_id: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || models::download_model_blocking(&app, &model_id))
        .await
        .map_err(|e| format!("Download task failed: {e}"))?
}

#[tauri::command]
fn delete_model(app: AppHandle, model_id: String) -> Result<bool, String> {
    models::delete_model(&app, &model_id)
}

#[tauri::command]
fn get_dictation_status(state: State<'_, DictationState>) -> TranscriptUpdate {
    state.last_status.lock().expect("status lock").clone()
}

#[tauri::command]
async fn start_dictation(app: AppHandle) -> Result<TranscriptUpdate, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let settings_state = app.state::<SettingsState>();
        let dictation = app.state::<DictationState>();
        let Some(_guard) = dictation.try_begin_transition() else {
            return Ok(dictation.last_status.lock().expect("status lock").clone());
        };
        start_dictation_inner(&app, &settings_state, &dictation)
    })
    .await
    .map_err(|e| format!("start_dictation failed: {e}"))?
}

#[tauri::command]
async fn stop_dictation(app: AppHandle) -> Result<TranscriptUpdate, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let settings_state = app.state::<SettingsState>();
        let dictation = app.state::<DictationState>();
        let Some(_guard) = dictation.try_begin_transition() else {
            return Ok(dictation.last_status.lock().expect("status lock").clone());
        };
        stop_dictation_inner(&app, &settings_state, &dictation, false, false)
    })
    .await
    .map_err(|e| format!("stop_dictation failed: {e}"))?
}

#[tauri::command]
async fn toggle_dictation(app: AppHandle) -> Result<TranscriptUpdate, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let settings_state = app.state::<SettingsState>();
        let dictation = app.state::<DictationState>();
        let Some(_guard) = dictation.try_begin_transition() else {
            return Ok(dictation.last_status.lock().expect("status lock").clone());
        };
        let running = dictation.audio.lock().expect("audio lock").is_running();
        if running {
            stop_dictation_inner(&app, &settings_state, &dictation, false, false)
        } else {
            start_dictation_inner(&app, &settings_state, &dictation)
        }
    })
    .await
    .map_err(|e| format!("toggle_dictation failed: {e}"))?
}

#[tauri::command]
async fn finish_and_paste(app: AppHandle) -> Result<TranscriptUpdate, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let settings_state = app.state::<SettingsState>();
        let dictation = app.state::<DictationState>();
        let Some(_guard) = dictation.try_begin_transition() else {
            return Ok(dictation.last_status.lock().expect("status lock").clone());
        };
        stop_dictation_inner(&app, &settings_state, &dictation, true, true)
    })
    .await
    .map_err(|e| format!("finish_and_paste failed: {e}"))?
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .manage(SettingsState::default())
        .setup(|app| {
            if let Ok(data_dir) = app.path().app_data_dir() {
                log::init(data_dir.join("debug.log"));
            }
            let loaded = load_settings(app.handle());
            let initial_hotkey = loaded.hotkey.clone();
            if let Some(state) = app.try_state::<SettingsState>() {
                *state.settings.lock().expect("settings lock") = loaded;
            }
            app.manage(DictationState::new(app.handle().clone()));

            if let Err(err) = register_shortcut(app.handle(), &initial_hotkey) {
                log::line(&format!("[shortcut] register failed: {err}"));
            } else {
                log::line(&format!("[shortcut] registered: {initial_hotkey}"));
            }

            let show_item = MenuItem::with_id(app, "show", "Show Yaz Menu", true, None::<&str>)?;
            let dictate_item =
                MenuItem::with_id(app, "dictate", "Start / Stop Dictation", true, None::<&str>)?;
            let quit_item = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&show_item, &dictate_item, &quit_item])?;

            let mut tray_builder = TrayIconBuilder::new()
                .menu(&menu)
                .tooltip("Yaz Desktop")
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "show" => show_main_window(app),
                    "dictate" => handle_global_shortcut_trigger(app),
                    "quit" => app.exit(0),
                    _ => {}
                });
            if let Some(icon) = app.default_window_icon() {
                tray_builder = tray_builder.icon(icon.clone());
            }
            let _ = tray_builder.build(app)?;

            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() == "main" {
                if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_settings,
            save_settings,
            set_hotkey,
            trigger_overlay,
            cancel_dictation,
            open_mic_settings,
            open_accessibility_settings,
            get_permissions_status,
            request_mic_permission,
            request_accessibility_permission,
            get_installed_models,
            download_model,
            delete_model,
            get_dictation_status,
            start_dictation,
            stop_dictation,
            toggle_dictation,
            finish_and_paste
        ])
        .run(tauri::generate_context!())
        .expect("error while running Yaz Desktop");
}
