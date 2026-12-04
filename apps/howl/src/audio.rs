//! The sound card: one input stream while recording, one output stream while playing (cpal).
//! Streams live on the UI thread; their callbacks talk to it through `Shared`.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample};

use crate::buf::Buf;

#[derive(Default)]
struct Shared {
    /// Captured samples, interleaved, waiting for the UI thread to take them.
    capture: Mutex<Vec<f32>>,
    /// Playback position in file frames (`f64` bits).
    pos: AtomicU64,
    playing: AtomicBool,
    looping: AtomicBool,
    /// Loudest sample played on the left and right since the UI last asked (`f32` bits).
    peak: [AtomicU32; 2],
}

#[derive(Default)]
pub struct Engine {
    shared: Arc<Shared>,
    input: Option<cpal::Stream>,
    output: Option<cpal::Stream>,
    spare: Vec<f32>,
}

fn stream_error(e: cpal::StreamError) {
    eprintln!("howl: audio stream: {e}");
}

fn input_stream<T>(dev: &cpal::Device, cfg: &cpal::StreamConfig, keep: usize, shared: Arc<Shared>) -> Result<cpal::Stream, cpal::BuildStreamError>
where
    T: SizedSample + Send + 'static,
    f32: FromSample<T>,
{
    let channels = cfg.channels as usize;
    dev.build_input_stream(
        cfg,
        move |data: &[T], _: &cpal::InputCallbackInfo| {
            let mut buf = shared.capture.lock().unwrap_or_else(|e| e.into_inner());
            for frame in data.chunks_exact(channels) {
                buf.extend(frame[..keep].iter().map(|s| f32::from_sample(*s)));
            }
        },
        stream_error,
        None,
    )
}

/// What the output callback plays: frames `from..to` of `buf`, resampled to the device.
struct Job {
    buf: Arc<Buf>,
    from: usize,
    to: usize,
    step: f64,
    pos: f64,
}

fn output_stream<T>(dev: &cpal::Device, cfg: &cpal::StreamConfig, mut job: Job, shared: Arc<Shared>) -> Result<cpal::Stream, cpal::BuildStreamError>
where
    T: SizedSample + FromSample<f32> + Send + 'static,
{
    let channels = cfg.channels as usize;
    let sources = job.buf.channels();
    dev.build_output_stream(
        cfg,
        move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
            let mut peak = [0.0f32; 2];
            for frame in data.chunks_exact_mut(channels) {
                if job.pos >= job.to as f64 {
                    if shared.looping.load(Relaxed) && job.to > job.from {
                        job.pos = job.from as f64;
                    } else {
                        shared.playing.store(false, Relaxed);
                    }
                }
                if !shared.playing.load(Relaxed) {
                    frame.fill(T::EQUILIBRIUM);
                    continue;
                }
                let i = job.pos as usize;
                let f = (job.pos - i as f64) as f32;
                for (c, out) in frame.iter_mut().enumerate() {
                    // Mono plays on every speaker; stereo on the first two.
                    let v = if sources == 1 || c < sources.min(2) {
                        let s = &job.buf.ch[c.min(sources - 1)];
                        let a = s.get(i).copied().unwrap_or(0.0);
                        a + (s.get(i + 1).copied().unwrap_or(a) - a) * f
                    } else {
                        0.0
                    };
                    if c < 2 {
                        peak[c] = peak[c].max(v.abs());
                    }
                    *out = T::from_sample(v);
                }
                job.pos += job.step;
            }
            shared.pos.store(job.pos.min(job.to as f64).to_bits(), Relaxed);
            for (slot, p) in shared.peak.iter().zip(peak) {
                if p > f32::from_bits(slot.load(Relaxed)) {
                    slot.store(p.to_bits(), Relaxed);
                }
            }
        },
        stream_error,
        None,
    )
}

impl Engine {
    /// Input device names, and the system default's.
    pub fn devices() -> (Vec<String>, String) {
        let host = cpal::default_host();
        let names = host.input_devices().map(|d| d.filter_map(|d| d.name().ok()).collect()).unwrap_or_default();
        let default = host.default_input_device().and_then(|d| d.name().ok()).unwrap_or_default();
        (names, default)
    }

    /// Opens `device` (the system default when `None` or gone) at its own sample rate and
    /// starts capturing. Returns the rate and how many channels are kept (1 or 2).
    pub fn record(&mut self, device: Option<&str>) -> Result<(u32, usize), String> {
        self.stop_record();
        let host = cpal::default_host();
        let named = device.and_then(|name| host.input_devices().ok()?.find(|d| d.name().is_ok_and(|n| n == name)));
        let dev = named.or_else(|| host.default_input_device()).ok_or("No microphone found")?;
        let supported = dev.default_input_config().map_err(|e| format!("Microphone: {e}"))?;
        let cfg = supported.config();
        let keep = (cfg.channels as usize).min(2);
        if keep == 0 {
            return Err("The microphone has no channels".into());
        }
        self.shared.capture.lock().unwrap_or_else(|e| e.into_inner()).clear();
        let shared = self.shared.clone();
        let stream = match supported.sample_format() {
            SampleFormat::F32 => input_stream::<f32>(&dev, &cfg, keep, shared),
            SampleFormat::I16 => input_stream::<i16>(&dev, &cfg, keep, shared),
            SampleFormat::I32 => input_stream::<i32>(&dev, &cfg, keep, shared),
            SampleFormat::U16 => input_stream::<u16>(&dev, &cfg, keep, shared),
            other => return Err(format!("Unsupported microphone format {other:?}")),
        }
        .map_err(|e| format!("Microphone: {e}"))?;
        stream.play().map_err(|e| format!("Microphone: {e}"))?;
        self.input = Some(stream);
        Ok((cfg.sample_rate.0, keep))
    }

    pub fn stop_record(&mut self) {
        self.input = None;
    }

    /// Everything captured since the last call, interleaved.
    pub fn drain(&mut self) -> &[f32] {
        self.spare.clear();
        std::mem::swap(&mut *self.shared.capture.lock().unwrap_or_else(|e| e.into_inner()), &mut self.spare);
        &self.spare
    }

    /// Plays frames `from..to` of `buf` (recorded at `rate`) on the default output.
    pub fn play(&mut self, buf: Arc<Buf>, rate: u32, from: usize, to: usize, looping: bool) -> Result<(), String> {
        self.stop_play();
        if buf.channels() == 0 || to <= from {
            return Err("Nothing to play".into());
        }
        let host = cpal::default_host();
        let dev = host.default_output_device().ok_or("No speaker found")?;
        let supported = dev.default_output_config().map_err(|e| format!("Speaker: {e}"))?;
        let cfg = supported.config();
        let job = Job { buf, from, to, step: rate as f64 / cfg.sample_rate.0 as f64, pos: from as f64 };
        let shared = self.shared.clone();
        shared.pos.store((from as f64).to_bits(), Relaxed);
        shared.looping.store(looping, Relaxed);
        shared.playing.store(true, Relaxed);
        let stream = match supported.sample_format() {
            SampleFormat::F32 => output_stream::<f32>(&dev, &cfg, job, shared),
            SampleFormat::I16 => output_stream::<i16>(&dev, &cfg, job, shared),
            SampleFormat::I32 => output_stream::<i32>(&dev, &cfg, job, shared),
            SampleFormat::U16 => output_stream::<u16>(&dev, &cfg, job, shared),
            other => return Err(format!("Unsupported speaker format {other:?}")),
        }
        .map_err(|e| format!("Speaker: {e}"))?;
        stream.play().map_err(|e| format!("Speaker: {e}"))?;
        self.output = Some(stream);
        Ok(())
    }

    pub fn stop_play(&mut self) {
        self.shared.playing.store(false, Relaxed);
        self.output = None;
    }

    /// False once playback has run past its end (and isn't looping).
    pub fn playing(&self) -> bool {
        self.shared.playing.load(Relaxed)
    }

    pub fn set_looping(&self, looping: bool) {
        self.shared.looping.store(looping, Relaxed);
    }

    /// Playback position in file frames.
    pub fn position(&self) -> f64 {
        f64::from_bits(self.shared.pos.load(Relaxed))
    }

    /// The loudest sample played per side since the last call.
    pub fn take_peaks(&self) -> [f32; 2] {
        [0, 1].map(|c| f32::from_bits(self.shared.peak[c].swap(0, Relaxed)))
    }
}