// SPDX-License-Identifier: GPL-3.0-or-later
//
// Piper speech provider for Spiel, on libpiper (OHF-Voice/piper1-gpl).
//
// Implements org.freedesktop.Speech.Provider (libspeechprovider's interface)
// at ai.piper.Speech.Provider, /ai/piper/Speech/Provider, as before the port.

mod audio;
mod piper;
#[macro_use]
mod synth;
mod text;
mod voices;

use speechprovider::VoiceFeature;
use std::future::pending;
use std::path::PathBuf;
use std::result::Result;
use std::sync::Arc;
use std::thread;
use zbus::zvariant::OwnedFd;
use zbus::{dbus_interface, ConnectionBuilder, MessageHeader, SignalContext};

static VOICES_DIR: &str = include_str!(concat!(env!("OUT_DIR"), "/voices_path.txt"));
static ESPEAK_DATA_DIR: &str = include_str!(concat!(env!("OUT_DIR"), "/espeak_data_path.txt"));

#[derive(Clone, Debug, zbus::DBusError)]
#[dbus_error(prefix = "ai.piper.Speech.Provider.Error")]
pub enum PiperProviderError {
    Failed,
}

/// Features every voice supports through the provider's own SSML handling
/// (see text.rs) and sentence segmentation (see synth.rs).
fn voice_features() -> VoiceFeature {
    VoiceFeature::EVENTS_SENTENCE
        | VoiceFeature::EVENTS_SSML_MARK
        | VoiceFeature::SSML_SAY_AS_TELEPHONE
        | VoiceFeature::SSML_SAY_AS_CHARACTERS
        | VoiceFeature::SSML_SAY_AS_CHARACTERS_GLYPHS
        | VoiceFeature::SSML_SUB
        | VoiceFeature::SSML_BREAK
        | VoiceFeature::SSML_SENTENCE_PARAGRAPH
}

fn espeak_data_dir() -> Option<PathBuf> {
    std::env::var_os("PIPER_ESPEAK_DATA")
        .map(PathBuf::from)
        .or_else(|| (!ESPEAK_DATA_DIR.is_empty()).then(|| PathBuf::from(ESPEAK_DATA_DIR)))
}

struct Speaker {
    dirs: Vec<PathBuf>,
    paths: Arc<synth::Paths>,
}

#[dbus_interface(name = "org.freedesktop.Speech.Provider")]
impl Speaker {
    #[dbus_interface(property)]
    async fn name(&self) -> String {
        "Piper".to_string()
    }

    #[dbus_interface(property)]
    async fn voices(&self) -> Vec<(String, String, String, u64, Vec<String>)> {
        let features = voice_features().bits() as u64;
        voices::all_voices(&self.dirs)
            .into_iter()
            .map(|v| {
                (
                    v.name,
                    v.identifier,
                    format!("audio/x-spiel,format=S16LE,channels=1,rate={}", v.sample_rate),
                    features,
                    v.languages,
                )
            })
            .collect()
    }

    #[allow(clippy::too_many_arguments)]
    async fn synthesize(
        &self,
        fd: OwnedFd,
        utterance: &str,
        voice_id: &str,
        pitch: f32,
        rate: f32,
        is_ssml: bool,
        _language: &str,
        #[zbus(header)] _header: MessageHeader<'_>,
        #[zbus(signal_context)] _ctxt: SignalContext<'_>,
    ) -> Result<(), PiperProviderError> {
        let (identifier, speaker) = match voice_id.split_once('#') {
            Some((id, idx)) => (id, idx.parse::<i32>().ok()),
            None => (voice_id, None),
        };
        let Some(model) = voices::find_model(&self.dirs, identifier) else {
            eprintln!("speech-provider-piper: unknown voice `{voice_id}`");
            return Err(PiperProviderError::Failed);
        };
        let sample_rate = voices::voices_for(&model)
            .first()
            .map(|v| v.sample_rate)
            .unwrap_or(22050);
        debug!("synthesize voice={voice_id} pitch={pitch} rate={rate} ssml={is_ssml} len={}", utterance.len());
        let req = synth::Request {
            // SAFETY: into_raw_fd() hands over ownership of a valid descriptor
            fd: unsafe {
                <std::os::fd::OwnedFd as std::os::fd::FromRawFd>::from_raw_fd(
                    std::os::fd::IntoRawFd::into_raw_fd(fd),
                )
            },
            text: utterance.to_string(),
            model,
            speaker,
            pitch,
            rate,
            is_ssml,
            sample_rate,
        };
        let paths = self.paths.clone();
        thread::Builder::new()
            .name(String::from("synth"))
            .spawn(move || synth::run(req, &paths))
            .map_err(|_| PiperProviderError::Failed)?;
        Ok(())
    }
}

#[async_std::main]
async fn main() -> zbus::Result<()> {
    let espeak_data = espeak_data_dir();
    let data_dir = espeak_data.as_ref().and_then(|p| p.parent().map(PathBuf::from));
    debug!("libpiper {}, espeak-ng data {:?}", piper::version(), espeak_data);

    let speaker = Speaker {
        dirs: voices::voices_dirs(VOICES_DIR),
        paths: Arc::new(synth::Paths { espeak_data, data_dir }),
    };

    let _conn = ConnectionBuilder::session()?
        .name("ai.piper.Speech.Provider")?
        .serve_at("/ai/piper/Speech/Provider", speaker)?
        .build()
        .await?;

    pending::<()>().await;

    Ok(())
}
