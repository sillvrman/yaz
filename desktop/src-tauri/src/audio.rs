//! Desktop audio capture layer (16 kHz mono f32 PCM for TinyASR).
//! Uses `cpal` on a dedicated thread so the `!Send` audio stream stays safely owned.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Sample, SampleFormat};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const TARGET_SAMPLE_RATE: f64 = 16_000.0;
const CHUNK_SAMPLES: usize = 1_600; // 100 ms at 16 kHz

pub struct AudioCapture {
    stop_flag: Option<Arc<AtomicBool>>,
    handle: Option<JoinHandle<()>>,
}

impl Default for AudioCapture {
    fn default() -> Self {
        Self {
            stop_flag: None,
            handle: None,
        }
    }
}

impl AudioCapture {
    pub fn is_running(&self) -> bool {
        self.stop_flag.is_some()
    }

    pub fn start(
        &mut self,
        on_chunk: Arc<dyn Fn(Vec<f32>) + Send + Sync>,
        on_level: Arc<dyn Fn(f32) + Send + Sync>,
    ) -> Result<(), String> {
        self.stop();

        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop_flag);
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();

        let handle = thread::spawn(move || {
            let result =
                run_capture_thread(on_chunk, Arc::clone(&stop_clone), ready_tx.clone(), on_level);
            if let Err(err) = result {
                let _ = ready_tx.send(Err(err));
            }
        });

        match ready_rx.recv() {
            Ok(Ok(())) => {
                self.stop_flag = Some(stop_flag);
                self.handle = Some(handle);
                Ok(())
            }
            Ok(Err(err)) => {
                let _ = handle.join();
                Err(err)
            }
            Err(_) => {
                let _ = handle.join();
                Err("Audio capture thread exited before starting".into())
            }
        }
    }

    pub fn stop(&mut self) {
        if let Some(flag) = self.stop_flag.take() {
            flag.store(true, Ordering::Relaxed);
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for AudioCapture {
    fn drop(&mut self) {
        self.stop();
    }
}

struct LinearResampler {
    ratio: f64,
    phase: f64,
    prev: f32,
    has_prev: bool,
    pending: Vec<f32>,
    last_level_emit: Instant,
}

impl LinearResampler {
    fn new(input_rate: u32) -> Self {
        Self {
            ratio: input_rate as f64 / TARGET_SAMPLE_RATE,
            phase: 0.0,
            prev: 0.0,
            has_prev: false,
            pending: Vec::with_capacity(CHUNK_SAMPLES * 2),
            last_level_emit: Instant::now(),
        }
    }

    fn push_mono(
        &mut self,
        samples: &[f32],
        on_chunk: &Arc<dyn Fn(Vec<f32>) + Send + Sync>,
        on_level: &Arc<dyn Fn(f32) + Send + Sync>,
    ) {
        if samples.is_empty() {
            return;
        }

        if self.last_level_emit.elapsed() >= Duration::from_millis(60) {
            self.last_level_emit = Instant::now();
            let sum_sq: f32 = samples.iter().map(|s| s * s).sum();
            let rms = (sum_sq / samples.len() as f32).sqrt();
            // Map real MacBook mic RMS (~0.002..0.05) into a responsive [0, 1] meter curve
            let level = (rms.sqrt() * 3.8).clamp(0.0, 1.0);
            on_level(level);
        }

        if (self.ratio - 1.0).abs() < 1e-6 {
            self.pending.extend_from_slice(samples);
        } else {
            for &s in samples {
                if !self.has_prev {
                    self.prev = s;
                    self.has_prev = true;
                    continue;
                }
                while self.phase < 1.0 {
                    let interp = self.prev + (s - self.prev) * self.phase as f32;
                    self.pending.push(interp.clamp(-1.0, 1.0));
                    self.phase += self.ratio;
                }
                self.phase -= 1.0;
                self.prev = s;
            }
        }

        while self.pending.len() >= CHUNK_SAMPLES {
            let chunk: Vec<f32> = self.pending.drain(..CHUNK_SAMPLES).collect();
            on_chunk(chunk);
        }
    }

    fn flush(&mut self, on_chunk: &Arc<dyn Fn(Vec<f32>) + Send + Sync>) {
        if !self.pending.is_empty() {
            let chunk = std::mem::take(&mut self.pending);
            on_chunk(chunk);
        }
    }
}

fn push_interleaved<T: Sample>(
    data: &[T],
    channels: usize,
    resampler: &mut LinearResampler,
    on_chunk: &Arc<dyn Fn(Vec<f32>) + Send + Sync>,
    on_level: &Arc<dyn Fn(f32) + Send + Sync>,
    to_f32: impl Fn(T) -> f32,
) {
    if channels == 0 || data.is_empty() {
        return;
    }
    let mut mono = Vec::with_capacity(data.len() / channels + 1);
    for frame in data.chunks(channels) {
        let sum: f32 = frame.iter().map(|&s| to_f32(s)).sum();
        mono.push((sum / frame.len() as f32).clamp(-1.0, 1.0));
    }
    resampler.push_mono(&mono, on_chunk, on_level);
}

fn run_capture_thread(
    on_chunk: Arc<dyn Fn(Vec<f32>) + Send + Sync>,
    stop_flag: Arc<AtomicBool>,
    ready_tx: Sender<Result<(), String>>,
    on_level: Arc<dyn Fn(f32) + Send + Sync>,
) -> Result<(), String> {
    let host = cpal::default_host();
    let device = host
        .default_input_device()
        .ok_or_else(|| "No microphone input device found".to_string())?;
    let device_name = device.name().unwrap_or_else(|_| "unknown".into());
    let supported = device
        .default_input_config()
        .map_err(|e| format!("Failed to query microphone config: {e}"))?;

    let sample_format = supported.sample_format();
    let config: cpal::StreamConfig = supported.into();
    let channels = config.channels as usize;
    let sample_rate = config.sample_rate.0;
    crate::log::line(&format!(
        "[audio] opened device='{device_name}' rate={sample_rate} ch={channels} fmt={sample_format:?}"
    ));

    let resampler = Arc::new(std::sync::Mutex::new(LinearResampler::new(sample_rate)));
    let err_fn = move |err: cpal::StreamError| {
        crate::log::line(&format!("[audio] stream error: {err}"));
    };

    let chunk_ref_root = Arc::clone(&on_chunk);
    let stream = match sample_format {
        SampleFormat::F32 => {
            let resampler_ref = Arc::clone(&resampler);
            let stop_ref = Arc::clone(&stop_flag);
            let level_ref = Arc::clone(&on_level);
            device.build_input_stream(
                &config,
                move |data: &[f32], _| {
                    if stop_ref.load(Ordering::Relaxed) {
                        return;
                    }
                    if let Ok(mut r) = resampler_ref.lock() {
                        push_interleaved(
                            data,
                            channels,
                            &mut r,
                            &chunk_ref_root,
                            &level_ref,
                            |s| s,
                        );
                    }
                },
                err_fn,
                None,
            )
        }
        SampleFormat::I16 => {
            let resampler_ref = Arc::clone(&resampler);
            let stop_ref = Arc::clone(&stop_flag);
            let level_ref = Arc::clone(&on_level);
            device.build_input_stream(
                &config,
                move |data: &[i16], _| {
                    if stop_ref.load(Ordering::Relaxed) {
                        return;
                    }
                    if let Ok(mut r) = resampler_ref.lock() {
                        push_interleaved(
                            data,
                            channels,
                            &mut r,
                            &chunk_ref_root,
                            &level_ref,
                            |s| s as f32 / i16::MAX as f32,
                        );
                    }
                },
                err_fn,
                None,
            )
        }
        SampleFormat::U16 => {
            let resampler_ref = Arc::clone(&resampler);
            let stop_ref = Arc::clone(&stop_flag);
            let level_ref = Arc::clone(&on_level);
            device.build_input_stream(
                &config,
                move |data: &[u16], _| {
                    if stop_ref.load(Ordering::Relaxed) {
                        return;
                    }
                    if let Ok(mut r) = resampler_ref.lock() {
                        push_interleaved(
                            data,
                            channels,
                            &mut r,
                            &chunk_ref_root,
                            &level_ref,
                            |s| (s as f32 - 32_768.0) / 32_768.0,
                        );
                    }
                },
                err_fn,
                None,
            )
        }
        other => {
            return Err(format!("Unsupported microphone sample format: {other:?}"));
        }
    }
    .map_err(|e| format!("Failed to open microphone stream: {e}"))?;

    stream
        .play()
        .map_err(|e| format!("Failed to start microphone stream: {e}"))?;

    let _ = ready_tx.send(Ok(()));

    while !stop_flag.load(Ordering::Relaxed) {
        thread::sleep(Duration::from_millis(20));
    }

    drop(stream);
    on_level(0.0);
    if let Ok(mut r) = resampler.lock() {
        r.flush(&on_chunk);
    }
    Ok(())
}
