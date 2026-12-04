//! Planar float audio with a min/max peak cache, splice edits with undo, and WAV in and out.

use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Frames per peak-cache entry.
pub const BLOCK: usize = 256;
const UNDO_DEPTH: usize = 64;

/// Audio as one `Vec<f32>` per channel, plus the lowest and highest sample of every `BLOCK`
/// frames so a zoomed-out waveform never reads every sample.
#[derive(Clone, Default)]
pub struct Buf {
    pub ch: Vec<Vec<f32>>,
    pk: Vec<Vec<[f32; 2]>>,
}

fn range(s: &[f32]) -> [f32; 2] {
    s.iter().fold([f32::MAX, f32::MIN], |r, &x| [r[0].min(x), r[1].max(x)])
}

impl Buf {
    pub fn new(channels: usize) -> Buf {
        Buf { ch: vec![Vec::new(); channels], pk: vec![Vec::new(); channels] }
    }

    pub fn from_planar(ch: Vec<Vec<f32>>) -> Buf {
        let mut buf = Buf { pk: vec![Vec::new(); ch.len()], ch };
        buf.repeak(0);
        buf
    }

    pub fn len(&self) -> usize {
        self.ch.first().map_or(0, Vec::len)
    }

    pub fn channels(&self) -> usize {
        self.ch.len()
    }

    /// Recomputes the peak cache from the block holding frame `from` to the end.
    fn repeak(&mut self, from: usize) {
        let first = from / BLOCK;
        for (s, pk) in self.ch.iter().zip(self.pk.iter_mut()) {
            pk.truncate(first);
            pk.extend(s[(first * BLOCK).min(s.len())..].chunks(BLOCK).map(range));
        }
    }

    pub fn append(&mut self, planar: &[Vec<f32>]) {
        let from = self.len();
        for (dst, src) in self.ch.iter_mut().zip(planar) {
            dst.extend_from_slice(src);
        }
        self.repeak(from);
    }

    /// Replaces `remove` frames at `at` with `insert` (one `Vec` per channel) and returns what
    /// was there.
    pub fn splice(&mut self, at: usize, remove: usize, insert: Vec<Vec<f32>>) -> Vec<Vec<f32>> {
        let end = (at + remove).min(self.len());
        let at = at.min(end);
        let removed = self.ch.iter_mut().zip(insert).map(|(dst, src)| dst.splice(at..end, src).collect()).collect();
        self.repeak(at);
        removed
    }

    /// The lowest and highest sample of channel `c` in frames `a..b`; `None` past the end.
    pub fn minmax(&self, c: usize, a: usize, b: usize) -> Option<[f32; 2]> {
        let s = &self.ch[c];
        let b = b.min(s.len());
        if a >= b {
            return None;
        }
        let (first, last) = (a.div_ceil(BLOCK), b / BLOCK);
        let join = |r: [f32; 2], x: [f32; 2]| [r[0].min(x[0]), r[1].max(x[1])];
        Some(if last > first {
            let edges = join(range(&s[a..first * BLOCK]), range(&s[last * BLOCK..b]));
            self.pk[c][first..last].iter().fold(edges, |r, x| join(r, *x))
        } else {
            range(&s[a..b])
        })
    }
}

/// "Replace `len` frames at `at` with `data`": one step of an edit, and of its undo.
struct Splice {
    at: usize,
    len: usize,
    data: Vec<Vec<f32>>,
}

/// The open recording: its audio, where it is saved, and its edit history.
pub struct Doc {
    pub rate: u32,
    /// Shared with the playback stream while it plays; edits copy only if it still holds it.
    pub buf: Arc<Buf>,
    pub path: Option<PathBuf>,
    pub dirty: bool,
    /// Bumped by every change to the audio, for the view's caches.
    pub rev: u64,
    undo: Vec<Vec<Splice>>,
    redo: Vec<Vec<Splice>>,
}

impl Doc {
    pub fn new(rate: u32, channels: usize) -> Doc {
        Doc::with(rate, vec![Vec::new(); channels], None)
    }

    pub fn with(rate: u32, ch: Vec<Vec<f32>>, path: Option<PathBuf>) -> Doc {
        Doc { rate, buf: Arc::new(Buf::from_planar(ch)), path, dirty: false, rev: 0, undo: Vec::new(), redo: Vec::new() }
    }

    pub fn len(&self) -> usize {
        self.buf.len()
    }

    pub fn channels(&self) -> usize {
        self.buf.channels()
    }

    pub fn name(&self) -> String {
        self.path
            .as_ref()
            .and_then(|p| p.file_name())
            .map_or_else(|| "Untitled".to_owned(), |n| n.to_string_lossy().into_owned())
    }

    /// No audio, one `Vec` per channel: what a delete inserts.
    pub fn nothing(&self) -> Vec<Vec<f32>> {
        vec![Vec::new(); self.channels()]
    }

    /// Applies `(at, remove, insert)` steps in order as one undoable edit.
    pub fn edit(&mut self, steps: Vec<(usize, usize, Vec<Vec<f32>>)>) {
        let group = steps.into_iter().map(|(at, len, data)| Splice { at, len, data }).collect();
        let inverse = self.apply(group);
        self.undo.push(inverse);
        if self.undo.len() > UNDO_DEPTH {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    fn apply(&mut self, group: Vec<Splice>) -> Vec<Splice> {
        let buf = Arc::make_mut(&mut self.buf);
        let mut inverse: Vec<Splice> = group
            .into_iter()
            .map(|s| {
                let at = s.at.min(buf.len());
                let len = s.data.first().map_or(0, Vec::len);
                Splice { at, len, data: buf.splice(at, s.len, s.data) }
            })
            .collect();
        inverse.reverse();
        self.rev += 1;
        self.dirty = true;
        inverse
    }

    pub fn undo(&mut self) -> bool {
        let Some(group) = self.undo.pop() else { return false };
        let inverse = self.apply(group);
        self.redo.push(inverse);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(group) = self.redo.pop() else { return false };
        let inverse = self.apply(group);
        self.undo.push(inverse);
        true
    }
}

/// How samples are written to a WAV file.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Depth {
    I16,
    I24,
    F32,
}

impl Depth {
    pub fn label(self) -> &'static str {
        match self {
            Depth::I16 => "16-bit",
            Depth::I24 => "24-bit",
            Depth::F32 => "32-bit float",
        }
    }

    pub fn next(self) -> Depth {
        match self {
            Depth::I24 => Depth::F32,
            Depth::F32 => Depth::I16,
            Depth::I16 => Depth::I24,
        }
    }
}

/// Reads a WAV file (any integer depth or float) as its sample rate and up to two channels.
pub fn load_wav(path: &Path) -> Result<(u32, Vec<Vec<f32>>), String> {
    read_wav(hound::WavReader::open(path).map_err(|e| e.to_string())?)
}

/// `load_wav` for a file's bytes, as a browser hands over a picked file.
#[cfg(target_arch = "wasm32")]
pub fn load_wav_bytes(bytes: &[u8]) -> Result<(u32, Vec<Vec<f32>>), String> {
    read_wav(hound::WavReader::new(std::io::Cursor::new(bytes)).map_err(|e| e.to_string())?)
}

fn read_wav<R: std::io::Read>(mut reader: hound::WavReader<R>) -> Result<(u32, Vec<Vec<f32>>), String> {
    let spec = reader.spec();
    let channels = spec.channels.max(1) as usize;
    let keep = channels.min(2);
    let frames = reader.duration() as usize;
    let mut out = vec![Vec::with_capacity(frames); keep];
    let mut push = |i: usize, x: f32| {
        if i % channels < keep {
            out[i % channels].push(x);
        }
    };
    match spec.sample_format {
        hound::SampleFormat::Float => {
            for (i, x) in reader.samples::<f32>().enumerate() {
                push(i, x.map_err(|e| e.to_string())?);
            }
        }
        hound::SampleFormat::Int => {
            let scale = 1.0 / (1i64 << (spec.bits_per_sample.clamp(1, 32) - 1)) as f32;
            for (i, x) in reader.samples::<i32>().enumerate() {
                push(i, x.map_err(|e| e.to_string())? as f32 * scale);
            }
        }
    }
    let len = out.iter().map(Vec::len).min().unwrap_or(0);
    out.iter_mut().for_each(|c| c.truncate(len));
    Ok((spec.sample_rate, out))
}

#[cfg(not(target_arch = "wasm32"))]
pub fn save_wav(path: &Path, rate: u32, ch: &[Vec<f32>], depth: Depth) -> Result<(), String> {
    write_wav(hound::WavWriter::create(path, wav_spec(rate, ch, depth)).map_err(|e| e.to_string())?, ch, depth)
}

/// `save_wav` into memory, for a browser download.
#[cfg(target_arch = "wasm32")]
pub fn wav_bytes(rate: u32, ch: &[Vec<f32>], depth: Depth) -> Result<Vec<u8>, String> {
    let mut out = std::io::Cursor::new(Vec::new());
    write_wav(hound::WavWriter::new(&mut out, wav_spec(rate, ch, depth)).map_err(|e| e.to_string())?, ch, depth)?;
    Ok(out.into_inner())
}

fn wav_spec(rate: u32, ch: &[Vec<f32>], depth: Depth) -> hound::WavSpec {
    let (bits_per_sample, sample_format) = match depth {
        Depth::I16 => (16, hound::SampleFormat::Int),
        Depth::I24 => (24, hound::SampleFormat::Int),
        Depth::F32 => (32, hound::SampleFormat::Float),
    };
    hound::WavSpec { channels: ch.len() as u16, sample_rate: rate, bits_per_sample, sample_format }
}

fn write_wav<W: std::io::Write + std::io::Seek>(mut writer: hound::WavWriter<W>, ch: &[Vec<f32>], depth: Depth) -> Result<(), String> {
    let full = match depth {
        Depth::I16 => 32_767.0,
        _ => 8_388_607.0,
    };
    for i in 0..ch.first().map_or(0, Vec::len) {
        for c in ch {
            match depth {
                Depth::F32 => writer.write_sample(c[i]),
                _ => writer.write_sample((c[i].clamp(-1.0, 1.0) * full).round() as i32),
            }
            .map_err(|e| e.to_string())?;
        }
    }
    writer.finalize().map_err(|e| e.to_string())
}

/// Linear resampling, for a take recorded at another rate than the file it lands in.
pub fn resample(s: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || s.is_empty() {
        return s.to_vec();
    }
    let n = (s.len() as f64 * to as f64 / from as f64).round() as usize;
    let step = from as f64 / to as f64;
    let last = s.len() - 1;
    (0..n)
        .map(|i| {
            let p = i as f64 * step;
            let j = p as usize;
            let (a, b) = (s[j.min(last)], s[(j + 1).min(last)]);
            a + (b - a) * (p - j as f64) as f32
        })
        .collect()
}

/// Fits audio to `channels`: mono doubles into stereo, stereo averages into mono.
pub fn conform(mut ch: Vec<Vec<f32>>, channels: usize) -> Vec<Vec<f32>> {
    if ch.len() == channels {
        return ch;
    }
    if ch.len() == 2 && channels == 1 {
        let right = ch.pop().unwrap_or_default();
        for (l, r) in ch[0].iter_mut().zip(&right) {
            *l = (*l + *r) * 0.5;
        }
        return ch;
    }
    let first = ch.first().cloned().unwrap_or_default();
    ch.resize(channels, first);
    ch
}