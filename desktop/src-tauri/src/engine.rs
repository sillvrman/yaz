//! Offline TinyASR streaming inference worker.
//! Runs on a dedicated OS thread so `tinyasr::Session` never needs to cross threads.

use serde::Serialize;
use std::path::PathBuf;
use std::sync::mpsc::{self, Sender};
use std::thread;
use tauri::{AppHandle, Emitter};
use tinyasr::{Event, Models, Options, Session, Word};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptUpdate {
    pub state: String,
    pub committed_text: String,
    pub preview_text: String,
    pub full_text: String,
    pub last_error: Option<String>,
}

impl TranscriptUpdate {
    pub fn idle() -> Self {
        Self {
            state: "idle".into(),
            committed_text: String::new(),
            preview_text: String::new(),
            full_text: String::new(),
            last_error: None,
        }
    }

    fn from_parts(state: &str, committed: &str, preview: &str) -> Self {
        let full_text = if preview.is_empty() {
            committed.to_string()
        } else if committed.is_empty() {
            preview.to_string()
        } else {
            format!("{committed} {preview}")
        };
        Self {
            state: state.to_string(),
            committed_text: committed.to_string(),
            preview_text: preview.to_string(),
            full_text,
            last_error: None,
        }
    }
}

pub enum WorkerCmd {
    Start {
        model_id: String,
        asr_path: PathBuf,
        vad_path: PathBuf,
        threads: usize,
        language_code: String,
        reply: Sender<Result<(), String>>,
    },
    PushAudio(Vec<f32>),
    Finish {
        reply: Sender<Result<TranscriptUpdate, String>>,
    },
    Cancel,
}

#[derive(Clone)]
pub struct TinyAsrWorker {
    tx: Sender<WorkerCmd>,
}

impl TinyAsrWorker {
    pub fn spawn(app: AppHandle) -> Self {
        let (tx, rx) = mpsc::channel::<WorkerCmd>();
        thread::Builder::new()
            .name("yaz-tinyasr-worker".into())
            .spawn(move || worker_loop(app, rx))
            .expect("failed to spawn TinyASR worker thread");
        Self { tx }
    }

    pub fn sender(&self) -> Sender<WorkerCmd> {
        self.tx.clone()
    }

    pub fn start_session(
        &self,
        model_id: String,
        asr_path: PathBuf,
        vad_path: PathBuf,
        threads: usize,
        language_code: String,
    ) -> Result<(), String> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.tx
            .send(WorkerCmd::Start {
                model_id,
                asr_path,
                vad_path,
                threads,
                language_code,
                reply: reply_tx,
            })
            .map_err(|_| "TinyASR worker thread stopped".to_string())?;
        reply_rx
            .recv()
            .map_err(|_| "TinyASR worker did not reply".to_string())?
    }

    pub fn finish_session(&self) -> Result<TranscriptUpdate, String> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.tx
            .send(WorkerCmd::Finish { reply: reply_tx })
            .map_err(|_| "TinyASR worker thread stopped".to_string())?;
        reply_rx
            .recv()
            .map_err(|_| "TinyASR worker did not reply".to_string())?
    }

    #[allow(dead_code)]
    pub fn cancel_session(&self) {
        let _ = self.tx.send(WorkerCmd::Cancel);
    }
}

fn worker_loop(app: AppHandle, rx: mpsc::Receiver<WorkerCmd>) {
    let mut models: Option<Models> = None;
    let mut loaded_model_id: Option<String> = None;
    let mut loaded_threads: usize = 0;

    let mut session: Option<Session> = None;
    let mut committed = String::new();
    let mut last_preview = String::new();

    while let Ok(cmd) = rx.recv() {
        match cmd {
            WorkerCmd::Start {
                model_id,
                asr_path,
                vad_path,
                threads,
                language_code,
                reply,
            } => {
                session = None;
                committed.clear();
                last_preview.clear();

                let threads = threads.clamp(1, 8);
                let needs_reload = models.is_none()
                    || loaded_model_id.as_deref() != Some(model_id.as_str())
                    || loaded_threads != threads;

                if needs_reload {
                    match Models::load_file(&asr_path, &vad_path) {
                        Ok(mut m) => {
                            if threads > 1 {
                                m.set_threads(threads);
                            }
                            crate::log::line(&format!(
                                "[engine] loaded model={model_id} langs={:?} threads={threads}",
                                m.langs()
                            ));
                            models = Some(m);
                            loaded_model_id = Some(model_id);
                            loaded_threads = threads;
                        }
                        Err(err) => {
                            crate::log::line(&format!("[engine] load error: {err}"));
                            let _ = reply.send(Err(format!("Failed to load TinyASR model: {err}")));
                            continue;
                        }
                    }
                }

                let m = models.as_ref().expect("models loaded");
                let lang = resolve_language(&m.langs(), &language_code);
                let mut opts = Options::default();
                opts.beam = 4;
                opts.low_cpu = false;

                match Session::new(m, &lang, opts) {
                    Ok(s) => {
                        session = Some(s);
                        let _ = app.emit(
                            "dictation-update",
                            TranscriptUpdate::from_parts("recording", "", ""),
                        );
                        let _ = reply.send(Ok(()));
                    }
                    Err(err) => {
                        let _ = reply.send(Err(format!("Failed to create TinyASR session: {err}")));
                    }
                }
            }
            WorkerCmd::PushAudio(samples) => {
                let Some(s) = session.as_mut() else {
                    continue;
                };
                if samples.is_empty() {
                    continue;
                }
                let events = s.push(&samples);
                if !events.is_empty() {
                    crate::log::line(&format!("[engine] push events={}", events.len()));
                }
                if apply_events(&events, &mut committed, &mut last_preview) {
                    let update =
                        TranscriptUpdate::from_parts("recording", committed.trim(), &last_preview);
                    crate::log::line(&format!("[engine] transcript='{}'", update.full_text));
                    let _ = app.emit("dictation-update", update);
                }
            }
            WorkerCmd::Finish { reply } => {
                if let Some(mut s) = session.take() {
                    let events = s.finish();
                    apply_events(&events, &mut committed, &mut last_preview);
                    last_preview.clear();
                }
                let update = TranscriptUpdate::from_parts("idle", committed.trim(), "");
                crate::log::line(&format!("[engine] finish text='{}'", update.full_text));
                let _ = app.emit("dictation-update", update.clone());
                let _ = reply.send(Ok(update));
            }
            WorkerCmd::Cancel => {
                session = None;
                committed.clear();
                last_preview.clear();
                let _ = app.emit("dictation-update", TranscriptUpdate::idle());
            }
        }
    }
}

fn resolve_language(supported: &[&str], requested: &str) -> String {
    if supported.is_empty() {
        let trimmed = requested.trim();
        return if trimmed.is_empty() {
            "fa".into()
        } else {
            trimmed.into()
        };
    }
    let req = requested.trim();
    if let Some(found) = supported.iter().find(|l| l.eq_ignore_ascii_case(req)) {
        return (*found).to_string();
    }
    if let Some(fa) = supported.iter().find(|l| l.eq_ignore_ascii_case("fa")) {
        return (*fa).to_string();
    }
    supported[0].to_string()
}

fn apply_events(events: &[Event], committed: &mut String, last_preview: &mut String) -> bool {
    let mut saw_partial = false;
    let mut saw_commit_or_replace = false;
    let mut next_preview = String::new();

    for ev in events {
        match ev {
            Event::Commit(words) => {
                saw_commit_or_replace = true;
                append_words(committed, words);
            }
            Event::Replace(words) => {
                saw_commit_or_replace = true;
                committed.clear();
                append_words(committed, words);
            }
            Event::Partial { open, tail } => {
                saw_partial = true;
                let mut sb = String::new();
                append_words(&mut sb, open);
                append_words(&mut sb, tail);
                next_preview = sb.trim().to_string();
            }
            Event::Eou { .. } => {}
        }
    }

    if saw_partial {
        *last_preview = next_preview;
        true
    } else if saw_commit_or_replace {
        last_preview.clear();
        true
    } else {
        false
    }
}

fn append_words(target: &mut String, words: &[Word]) {
    for w in words {
        if w.text.is_empty() {
            continue;
        }
        if !w.join && !target.is_empty() && !target.ends_with(' ') && !target.ends_with('\n') {
            target.push(' ');
        }
        target.push_str(&w.text);
    }
}
