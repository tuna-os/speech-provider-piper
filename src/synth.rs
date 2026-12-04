// SPDX-License-Identifier: GPL-3.0-or-later
//
// Running one Synthesize request: segment the text, synthesize it chunk by
// chunk with libpiper, and stream audio and events to the client's pipe.
//
// Streaming: audio goes out as soon as libpiper returns a chunk. Voices split
// into encoder/decoder return sub-sentence chunks (first one after ~32 latent
// frames); other voices return one chunk per sentence, so the provider also
// cuts the text into sentences itself.
//
// Cancel: libspiel cancels by closing the read end of the pipe. The request
// thread polls the pipe for POLLERR before every libpiper call and every
// write, so work stops after at most one chunk; a write to a closed pipe
// fails with EPIPE (Rust ignores SIGPIPE) instead of blocking.
//
// Concurrency: each voice has a small pool of libpiper synthesizers. A screen
// reader cancels and immediately speaks again; the cancelled request may still
// be inside one libpiper call, so the new request takes a second synthesizer
// instead of waiting for it. The pool grows on demand up to
// $PIPER_PROVIDER_MAX_SYNTHS per voice (default 2).

use crate::audio::{pitch_factor, rate_factor, to_s16le, Resampler};
use crate::piper::{PiperSynthesizeOptions, Synthesizer};
use crate::text::{self, Piece};
use crate::voices::Model;
use speechprovider::{EventType, StreamWriter};
use std::collections::HashMap;
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, LazyLock, Mutex};
use std::time::{Duration, Instant};

/// Bytes of audio per stream chunk. This must not exceed PIPE_BUF (4096 on
/// Linux): libspeechprovider's reader (up to at least 1.0.3) does a single
/// read() per field and does not retry short reads, and only writes of at most
/// PIPE_BUF bytes are atomic on a pipe. A larger chunk can be read partially,
/// which desynchronises the stream and ends the utterance early.
const AUDIO_FRAME_BYTES: usize = 4096;

pub fn debug_enabled() -> bool {
    static ON: LazyLock<bool> = LazyLock::new(|| std::env::var_os("PIPER_PROVIDER_DEBUG").is_some());
    *ON
}

macro_rules! debug {
    ($($arg:tt)*) => {
        if crate::synth::debug_enabled() {
            eprintln!("[speech-provider-piper {:?}] {}", std::thread::current().id(), format!($($arg)*));
        }
    };
}

/// True once the client has closed its end of the pipe.
pub fn peer_closed(fd: RawFd) -> bool {
    let mut pfd = libc::pollfd { fd, events: 0, revents: 0 };
    let r = unsafe { libc::poll(&mut pfd, 1, 0) };
    r > 0 && (pfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL)) != 0
}

pub struct Paths {
    pub espeak_data: Option<PathBuf>,
    pub data_dir: Option<PathBuf>,
}

struct Pool {
    idle: Mutex<(Vec<Synthesizer>, usize)>, // (idle synthesizers, number created)
    cv: Condvar,
}

static POOLS: LazyLock<Mutex<HashMap<PathBuf, Arc<Pool>>>> = LazyLock::new(Default::default);

fn max_synths() -> usize {
    std::env::var("PIPER_PROVIDER_MAX_SYNTHS")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|n: &usize| *n >= 1)
        .unwrap_or(2)
}

struct Lease {
    pool: Arc<Pool>,
    synth: Option<Synthesizer>,
}

impl Drop for Lease {
    fn drop(&mut self) {
        if let Some(s) = self.synth.take() {
            let mut g = self.pool.idle.lock().unwrap_or_else(|e| e.into_inner());
            g.0.push(s);
            self.pool.cv.notify_one();
        }
    }
}

/// Get a synthesizer for `model`, creating one if none is idle and the pool
/// may grow. Gives up (None) if the client goes away while waiting.
fn acquire(model: &Model, paths: &Paths, fd: RawFd) -> Result<Option<Lease>, String> {
    let pool = {
        let mut pools = POOLS.lock().unwrap_or_else(|e| e.into_inner());
        pools
            .entry(model.model.clone())
            .or_insert_with(|| Arc::new(Pool { idle: Mutex::new((Vec::new(), 0)), cv: Condvar::new() }))
            .clone()
    };
    let mut g = pool.idle.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if let Some(s) = g.0.pop() {
            drop(g);
            return Ok(Some(Lease { pool, synth: Some(s) }));
        }
        if g.1 < max_synths() {
            g.1 += 1;
            drop(g);
            let t = Instant::now();
            match Synthesizer::new(
                &model.model,
                &model.config,
                paths.espeak_data.as_deref(),
                paths.data_dir.as_deref(),
            ) {
                Ok(s) => {
                    debug!("loaded {} in {:?}", model.model.display(), t.elapsed());
                    return Ok(Some(Lease { pool, synth: Some(s) }));
                }
                Err(e) => {
                    pool.idle.lock().unwrap_or_else(|e| e.into_inner()).1 -= 1;
                    return Err(e.to_string());
                }
            }
        }
        let (g2, _) = pool
            .cv
            .wait_timeout(g, Duration::from_millis(20))
            .unwrap_or_else(|e| e.into_inner());
        g = g2;
        if peer_closed(fd) {
            return Ok(None);
        }
    }
}

pub struct Request {
    pub fd: OwnedFd,
    pub text: String,
    pub model: Model,
    pub speaker: Option<i32>,
    pub pitch: f32,
    pub rate: f32,
    pub is_ssml: bool,
    pub sample_rate: u32,
}

struct Out {
    writer: StreamWriter,
    fd: RawFd,
    bytes: Vec<u8>,
    first_audio: Option<Instant>,
}

impl Out {
    fn closed(&self) -> bool {
        peer_closed(self.fd)
    }

    /// Write S16 audio in frames; false if the client went away.
    fn audio(&mut self, samples: &[f32]) -> bool {
        self.bytes.clear();
        to_s16le(samples, &mut self.bytes);
        let bytes = std::mem::take(&mut self.bytes);
        for frame in bytes.chunks(AUDIO_FRAME_BYTES) {
            if self.closed() {
                self.bytes = bytes;
                return false;
            }
            self.writer.send_audio(frame);
            if self.first_audio.is_none() {
                self.first_audio = Some(Instant::now());
            }
        }
        self.bytes = bytes;
        true
    }

    fn event(&self, kind: EventType, start: u32, end: u32, name: &str) -> bool {
        if self.closed() {
            return false;
        }
        self.writer.send_event(kind, start, end, name);
        true
    }
}

pub fn run(req: Request, paths: &Paths) {
    let t0 = Instant::now();
    let fd = req.fd.as_raw_fd();
    // The writer takes ownership of the descriptor and closes it when dropped,
    // which is how the client sees the end of the stream.
    let raw = std::os::fd::IntoRawFd::into_raw_fd(req.fd);
    let mut out = Out { writer: StreamWriter::new(raw), fd, bytes: Vec::new(), first_audio: None };
    out.writer.send_stream_header();

    let pieces = if req.is_ssml { text::ssml(&req.text) } else { text::plain(&req.text) };

    let lease = match acquire(&req.model, paths, fd) {
        Ok(Some(l)) => l,
        Ok(None) => {
            debug!("cancelled while waiting for a synthesizer after {:?}", t0.elapsed());
            return;
        }
        Err(e) => {
            eprintln!("speech-provider-piper: {e}");
            return;
        }
    };
    let mut lease = lease;
    let synth = lease.synth.as_mut().unwrap();

    let pitch = pitch_factor(req.pitch);
    let mut opts: PiperSynthesizeOptions = synth.defaults;
    opts.length_scale = synth.defaults.length_scale * rate_factor(req.rate) * pitch as f32;
    if let Some(sid) = req.speaker {
        opts.speaker_id = sid;
    }
    let mut resampler = Resampler::new(pitch);
    let mut shifted = Vec::new();
    let mut sample_rate = req.sample_rate;
    let mut cancelled = false;

    'pieces: for piece in pieces {
        if out.closed() {
            cancelled = true;
            break;
        }
        match piece {
            Piece::Mark { name, pos } => {
                if !out.event(EventType::Mark, pos, pos, &name) {
                    cancelled = true;
                    break;
                }
            }
            Piece::Break { ms } => {
                let silence = vec![0f32; (sample_rate as u64 * ms as u64 / 1000) as usize];
                if !out.audio(&silence) {
                    cancelled = true;
                    break;
                }
            }
            Piece::Sentence { text, start, end } => {
                if !out.event(EventType::Sentence, start, end, "") {
                    cancelled = true;
                    break;
                }
                if let Err(e) = synth.start(&text, &opts) {
                    eprintln!("speech-provider-piper: {e}");
                    continue;
                }
                loop {
                    if out.closed() {
                        cancelled = true;
                        break 'pieces;
                    }
                    let chunk = match synth.next() {
                        Ok(c) => c,
                        Err(e) => {
                            eprintln!("speech-provider-piper: {e}");
                            break;
                        }
                    };
                    if chunk.sample_rate > 0 {
                        sample_rate = chunk.sample_rate;
                    }
                    let is_last = chunk.is_last;
                    shifted.clear();
                    resampler.process(chunk.samples, &mut shifted);
                    if !shifted.is_empty() && !out.audio(&shifted) {
                        cancelled = true;
                        break 'pieces;
                    }
                    if is_last {
                        break;
                    }
                }
            }
        }
    }
    drop(lease);
    if cancelled {
        debug!("cancel noticed {:?} after start", t0.elapsed());
    }
    debug!(
        "request done in {:?}, first audio after {:?}, streaming={}",
        t0.elapsed(),
        out.first_audio.map(|t| t - t0),
        req.model.streaming
    );
}
