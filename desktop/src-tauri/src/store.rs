use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Mutex;
use tauri::{AppHandle, Manager, State};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    pub engine_mode: String,
    pub selected_model_id: String,
    pub language_code: String,
    pub hotkey: String,
    pub num_threads: u32,
    pub auto_paste: bool,
    pub auto_copy: bool,
    pub theme_mode: String,
    pub gemini_api_key: String,
    pub groq_api_key: String,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            engine_mode: "tinyasr".into(),
            selected_model_id: "tinyasr-fa".into(),
            language_code: "fa".into(),
            hotkey: "CommandOrControl+Shift+Space".into(),
            num_threads: 4,
            auto_paste: true,
            auto_copy: true,
            theme_mode: "dark".into(),
            gemini_api_key: String::new(),
            groq_api_key: String::new(),
        }
    }
}

pub struct SettingsState {
    pub settings: Mutex<AppSettings>,
}

impl Default for SettingsState {
    fn default() -> Self {
        Self {
            settings: Mutex::new(AppSettings::default()),
        }
    }
}

pub fn settings_path(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app.path().app_config_dir().map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir.join("settings.json"))
}

pub fn load_settings(app: &AppHandle) -> AppSettings {
    let Ok(path) = settings_path(app) else {
        return AppSettings::default();
    };
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<AppSettings>(&raw).ok())
        .unwrap_or_default()
}

pub fn persist_settings(app: &AppHandle, settings: &AppSettings) -> Result<(), String> {
    let path = settings_path(app)?;
    let data = serde_json::to_string_pretty(settings).map_err(|e| e.to_string())?;
    std::fs::write(path, data).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn get_settings(state: State<'_, SettingsState>) -> AppSettings {
    state.settings.lock().expect("settings lock").clone()
}

#[tauri::command]
pub fn save_settings(
    app: AppHandle,
    state: State<'_, SettingsState>,
    settings: AppSettings,
) -> Result<(), String> {
    persist_settings(&app, &settings)?;
    *state.settings.lock().expect("settings lock") = settings;
    Ok(())
}
