use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TinyAsrModelSpec {
    pub id: &'static str,
    pub display_name: &'static str,
    pub approx_size_mb: u64,
    pub asr_file: &'static str,
    pub vad_file: &'static str,
    pub base_url: &'static str,
    pub gzipped: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelDownloadProgress {
    pub model_id: String,
    pub progress: f32,
    pub status_text: String,
    pub done: bool,
    pub error: Option<String>,
}

pub struct ResolvedTinyAsrPaths {
    pub asr_path: PathBuf,
    pub vad_path: PathBuf,
}

pub const TINYASR_MODELS: &[TinyAsrModelSpec] = &[
    TinyAsrModelSpec {
        id: "tinyasr-fa",
        display_name: "TinyASR Persian",
        approx_size_mb: 36,
        asr_file: "fa.tzf",
        vad_file: "silero_vad.onnx",
        base_url: "https://huggingface.co/TelegramMessenger/TinyASR/resolve/main/models",
        gzipped: true,
    },
    TinyAsrModelSpec {
        id: "tinyasr-en-fa",
        display_name: "TinyASR EN + FA",
        approx_size_mb: 31,
        asr_file: "en-fa.tzf",
        vad_file: "silero_vad.onnx",
        base_url: "https://huggingface.co/TelegramMessenger/TinyASR/resolve/main/models",
        gzipped: true,
    },
    TinyAsrModelSpec {
        id: "shenava-rizeh-v1.6",
        display_name: "Shenava Rizeh v1.6",
        approx_size_mb: 36,
        asr_file: "shenava-rizeh-v1.6.tzf",
        vad_file: "silero_vad.onnx",
        base_url: "https://huggingface.co/Reza2kn/Shenava-Rizeh-v1.6/resolve/main",
        gzipped: false,
    },
];

pub fn find_spec(model_id: &str) -> Option<&'static TinyAsrModelSpec> {
    TINYASR_MODELS.iter().find(|spec| spec.id == model_id)
}

pub fn models_root(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("Failed to resolve app data dir: {e}"))?
        .join("models");
    fs::create_dir_all(&dir).map_err(|e| format!("Failed to create models dir: {e}"))?;
    Ok(dir)
}

pub fn model_dir(app: &AppHandle, model_id: &str) -> Result<PathBuf, String> {
    Ok(models_root(app)?.join(model_id))
}

fn is_valid_dir(dir: &Path, spec: &TinyAsrModelSpec) -> bool {
    let asr = dir.join(spec.asr_file);
    let vad = dir.join(spec.vad_file);
    let asr_ok = fs::metadata(&asr)
        .map(|m| m.len() > 1_000_000)
        .unwrap_or(false);
    let vad_ok = fs::metadata(&vad)
        .map(|m| m.len() > 100_000)
        .unwrap_or(false);
    asr_ok && vad_ok
}

pub fn resolve_model(app: &AppHandle, model_id: &str) -> Result<Option<ResolvedTinyAsrPaths>, String> {
    let Some(spec) = find_spec(model_id) else {
        return Ok(None);
    };
    let dir = model_dir(app, spec.id)?;
    if !is_valid_dir(&dir, spec) {
        return Ok(None);
    }
    Ok(Some(ResolvedTinyAsrPaths {
        asr_path: dir.join(spec.asr_file),
        vad_path: dir.join(spec.vad_file),
    }))
}

pub fn installed_model_ids(app: &AppHandle) -> Result<Vec<String>, String> {
    let root = models_root(app)?;
    let mut ids = Vec::new();
    for spec in TINYASR_MODELS {
        if is_valid_dir(&root.join(spec.id), spec) {
            ids.push(spec.id.to_string());
        }
    }
    Ok(ids)
}

pub fn delete_model(app: &AppHandle, model_id: &str) -> Result<bool, String> {
    if find_spec(model_id).is_none() {
        return Err(format!("Unknown TinyASR model: {model_id}"));
    }
    let dir = model_dir(app, model_id)?;
    if !dir.exists() {
        return Ok(false);
    }
    fs::remove_dir_all(&dir).map_err(|e| format!("Failed to delete model: {e}"))?;
    Ok(true)
}

pub fn download_model_blocking(app: &AppHandle, model_id: &str) -> Result<(), String> {
    let spec = find_spec(model_id).ok_or_else(|| format!("Model '{model_id}' is not a TinyASR model"))?;
    let dir = model_dir(app, spec.id)?;
    fs::create_dir_all(&dir).map_err(|e| format!("Failed to create model dir: {e}"))?;

    let client = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .timeout(Duration::from_secs(300))
        .build()
        .map_err(|e| format!("HTTP client error: {e}"))?;

    let files = [spec.asr_file, spec.vad_file];
    let total_approx_bytes = (spec.approx_size_mb * 1024 * 1024).max(1) as f32;
    let mut downloaded_total: u64 = 0;

    for (index, target_name) in files.iter().enumerate() {
        let target_path = dir.join(target_name);
        if target_path.exists()
            && fs::metadata(&target_path).map(|m| m.len() > 10_000).unwrap_or(false)
        {
            downloaded_total += fs::metadata(&target_path).map(|m| m.len()).unwrap_or(0);
            continue;
        }

        let remote_name = if spec.gzipped {
            format!("{target_name}.gz")
        } else {
            target_name.to_string()
        };
        let url = format!("{}/{remote_name}", spec.base_url);
        let part_path = dir.join(format!("{remote_name}.part"));

        let response = client
            .get(&url)
            .send()
            .map_err(|e| format!("Failed to download {remote_name}: {e}"))?;
        if !response.status().is_success() {
            return Err(format!(
                "HTTP {} downloading {remote_name}",
                response.status().as_u16()
            ));
        }

        let mut reader: Box<dyn Read> = if spec.gzipped {
            Box::new(GzDecoder::new(response))
        } else {
            Box::new(response)
        };

        let result = (|| -> Result<(), String> {
            let mut out = File::create(&part_path)
                .map_err(|e| format!("Failed to create temp file: {e}"))?;
            let mut buf = vec![0u8; 64 * 1024];
            let mut last_emit = Instant::now();

            loop {
                let n = reader
                    .read(&mut buf)
                    .map_err(|e| format!("Download read error for {remote_name}: {e}"))?;
                if n == 0 {
                    break;
                }
                out.write_all(&buf[..n])
                    .map_err(|e| format!("Failed writing {target_name}: {e}"))?;
                downloaded_total += n as u64;

                if last_emit.elapsed() >= Duration::from_millis(120) {
                    last_emit = Instant::now();
                    let pct = (downloaded_total as f32 / total_approx_bytes).clamp(0.0, 0.99);
                    let mb = downloaded_total as f32 / (1024.0 * 1024.0);
                    let _ = app.emit(
                        "model-download-progress",
                        ModelDownloadProgress {
                            model_id: spec.id.to_string(),
                            progress: pct,
                            status_text: format!(
                                "Downloading {}/{} ({mb:.0} MB)",
                                index + 1,
                                files.len()
                            ),
                            done: false,
                            error: None,
                        },
                    );
                }
            }
            out.flush().map_err(|e| format!("Flush failed: {e}"))?;
            Ok(())
        })();

        if let Err(err) = result {
            let _ = fs::remove_file(&part_path);
            let _ = app.emit(
                "model-download-progress",
                ModelDownloadProgress {
                    model_id: spec.id.to_string(),
                    progress: 0.0,
                    status_text: "Download failed".into(),
                    done: true,
                    error: Some(err.clone()),
                },
            );
            return Err(err);
        }

        if target_path.exists() {
            let _ = fs::remove_file(&target_path);
        }
        fs::rename(&part_path, &target_path)
            .map_err(|e| format!("Failed moving {target_name} into place: {e}"))?;
    }

    let _ = app.emit(
        "model-download-progress",
        ModelDownloadProgress {
            model_id: spec.id.to_string(),
            progress: 1.0,
            status_text: "Ready".into(),
            done: true,
            error: None,
        },
    );
    Ok(())
}
