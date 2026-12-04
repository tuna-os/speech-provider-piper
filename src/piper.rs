// SPDX-License-Identifier: GPL-3.0-or-later
//
// Minimal FFI binding to libpiper (OHF-Voice/piper1-gpl, `libpiper/include/piper.h`).
//
// libpiper phonemizes with espeak-ng, whose state is process-global:
// `piper_create*` calls `espeak_Initialize`, `piper_synthesize_start` calls
// `espeak_SetVoiceByName` and `espeak_TextToPhonemesWithTerminator`, and
// `piper_free` calls `espeak_Terminate`. None of that is thread-safe, so
// creation and `start` are serialised through `ESPEAK_LOCK`, and synthesizers
// are never freed while the provider runs (freeing one would terminate espeak
// under every other synthesizer). `piper_synthesize_next` only runs
// onnxruntime and is safe to call concurrently on distinct synthesizers.

use std::ffi::{c_char, c_int, CStr, CString};
use std::path::Path;
use std::sync::Mutex;

pub const PIPER_OK: c_int = 0;
pub const PIPER_DONE: c_int = 1;

#[repr(C)]
pub struct PiperSynthesizer {
    _private: [u8; 0],
}

#[repr(C)]
#[derive(Debug)]
pub struct PiperAudioChunk {
    pub samples: *const f32,
    pub num_samples: usize,
    pub sample_rate: c_int,
    pub is_last: bool,
    pub phonemes: *const u32,
    pub num_phonemes: usize,
    pub phoneme_ids: *const c_int,
    pub num_phoneme_ids: usize,
    pub alignments: *const c_int,
    pub num_alignments: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PiperSynthesizeOptions {
    pub speaker_id: c_int,
    pub length_scale: f32,
    pub noise_scale: f32,
    pub noise_w_scale: f32,
}

#[repr(C)]
pub struct PiperCreateOptions {
    pub struct_size: usize,
    pub model_path: *const c_char,
    pub config_path: *const c_char,
    pub espeak_data_path: *const c_char,
    pub g2pw_model_dir: *const c_char,
    pub data_dir: *const c_char,
    pub openjtalk_dict_dir: *const c_char,
}

extern "C" {
    fn piper_create_with_options(options: *const PiperCreateOptions) -> *mut PiperSynthesizer;
    #[allow(dead_code)]
    fn piper_free(synth: *mut PiperSynthesizer);
    fn piper_default_synthesize_options(synth: *mut PiperSynthesizer) -> PiperSynthesizeOptions;
    fn piper_synthesize_start(
        synth: *mut PiperSynthesizer,
        text: *const c_char,
        options: *const PiperSynthesizeOptions,
    ) -> c_int;
    fn piper_synthesize_next(synth: *mut PiperSynthesizer, chunk: *mut PiperAudioChunk) -> c_int;
    fn piper_version() -> *const c_char;
}

/// Serialises everything in libpiper that touches espeak-ng.
pub static ESPEAK_LOCK: Mutex<()> = Mutex::new(());

pub fn version() -> String {
    unsafe {
        let v = piper_version();
        if v.is_null() {
            return String::from("unknown");
        }
        CStr::from_ptr(v).to_string_lossy().into_owned()
    }
}

#[derive(Debug)]
pub struct Error(pub String);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

fn cpath(p: &Path) -> Result<CString, Error> {
    CString::new(p.as_os_str().as_encoded_bytes())
        .map_err(|_| Error(format!("path contains NUL: {}", p.display())))
}

/// One libpiper synthesizer: a loaded voice plus the state of one utterance.
pub struct Synthesizer {
    raw: *mut PiperSynthesizer,
    pub defaults: PiperSynthesizeOptions,
}

// A synthesizer is used by one thread at a time (it moves between request
// threads through the pool); libpiper keeps no thread affinity.
unsafe impl Send for Synthesizer {}

/// Audio of one `next()` call. Samples are borrowed from the synthesizer and
/// stay valid until the next call.
pub struct Chunk<'a> {
    pub samples: &'a [f32],
    pub sample_rate: u32,
    pub is_last: bool,
}

impl Synthesizer {
    pub fn new(
        model: &Path,
        config: &Path,
        espeak_data: Option<&Path>,
        data_dir: Option<&Path>,
    ) -> Result<Synthesizer, Error> {
        let model_c = cpath(model)?;
        let config_c = cpath(config)?;
        let espeak_c = espeak_data.map(cpath).transpose()?;
        let data_c = data_dir.map(cpath).transpose()?;
        let opts = PiperCreateOptions {
            struct_size: std::mem::size_of::<PiperCreateOptions>(),
            model_path: model_c.as_ptr(),
            config_path: config_c.as_ptr(),
            espeak_data_path: espeak_c.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
            g2pw_model_dir: std::ptr::null(),
            data_dir: data_c.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
            openjtalk_dict_dir: std::ptr::null(),
        };
        let _espeak = ESPEAK_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // libpiper throws C++ exceptions across the C API on some malformed
        // configs; we cannot catch those here, so validate the config in Rust
        // first (see voices.rs) and treat NULL as the only error signal.
        let raw = unsafe { piper_create_with_options(&opts) };
        if raw.is_null() {
            return Err(Error(format!("libpiper could not load {}", model.display())));
        }
        let defaults = unsafe { piper_default_synthesize_options(raw) };
        Ok(Synthesizer { raw, defaults })
    }

    /// Phonemize `text` and queue it for synthesis.
    pub fn start(&mut self, text: &str, opts: &PiperSynthesizeOptions) -> Result<(), Error> {
        let text_c = CString::new(text.replace('\0', " ")).unwrap();
        let _espeak = ESPEAK_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let ret = unsafe { piper_synthesize_start(self.raw, text_c.as_ptr(), opts) };
        if ret != PIPER_OK {
            return Err(Error(format!("piper_synthesize_start failed ({ret})")));
        }
        Ok(())
    }

    /// Synthesize the next chunk. For split (encoder/decoder) voices this is a
    /// fraction of a sentence; otherwise it is a whole sentence.
    pub fn next(&mut self) -> Result<Chunk<'_>, Error> {
        let mut chunk = PiperAudioChunk {
            samples: std::ptr::null(),
            num_samples: 0,
            sample_rate: 0,
            is_last: false,
            phonemes: std::ptr::null(),
            num_phonemes: 0,
            phoneme_ids: std::ptr::null(),
            num_phoneme_ids: 0,
            alignments: std::ptr::null(),
            num_alignments: 0,
        };
        let ret = unsafe { piper_synthesize_next(self.raw, &mut chunk) };
        if ret < 0 {
            return Err(Error(format!("piper_synthesize_next failed ({ret})")));
        }
        let samples = if chunk.samples.is_null() || chunk.num_samples == 0 {
            &[][..]
        } else {
            unsafe { std::slice::from_raw_parts(chunk.samples, chunk.num_samples) }
        };
        Ok(Chunk {
            samples,
            sample_rate: chunk.sample_rate.max(0) as u32,
            is_last: chunk.is_last || ret == PIPER_DONE,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{align_of, offset_of, size_of};

    extern "C" {
        fn spp_abi_size(which: c_int) -> usize;
    }

    // Compare our #[repr(C)] layouts with the ones the C compiler computes
    // from piper.h (tests/abi.c, built by build.rs).
    #[test]
    fn abi_matches_piper_h() {
        unsafe {
            assert_eq!(spp_abi_size(0), size_of::<PiperAudioChunk>());
            assert_eq!(spp_abi_size(1), offset_of!(PiperAudioChunk, is_last));
            assert_eq!(spp_abi_size(2), offset_of!(PiperAudioChunk, phonemes));
            assert_eq!(spp_abi_size(3), offset_of!(PiperAudioChunk, num_alignments));
            assert_eq!(spp_abi_size(4), size_of::<PiperSynthesizeOptions>());
            assert_eq!(spp_abi_size(5), offset_of!(PiperSynthesizeOptions, noise_w_scale));
            assert_eq!(spp_abi_size(6), size_of::<PiperCreateOptions>());
            assert_eq!(spp_abi_size(7), offset_of!(PiperCreateOptions, openjtalk_dict_dir));
            assert_eq!(spp_abi_size(8), align_of::<PiperAudioChunk>());
        }
    }
}
