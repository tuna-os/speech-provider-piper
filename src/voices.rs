// SPDX-License-Identifier: GPL-3.0-or-later
//
// Voice discovery.
//
// Voices are piper1-gpl voices: `<name>.onnx` with its config `<name>.onnx.json`,
// optionally split for streaming into `<name>.encoder.onnx` and
// `<name>.decoder.onnx` (`python3 -m piper_tts.split_voice_for_streaming`).
//
// Two layouts are searched in every voices directory:
//
//   <dir>/<id>/<anything>.onnx.json   one voice per subdirectory; this is what
//                                     the Flatpak voice extensions install,
//                                     and <id> is the voice identifier
//                                     (unchanged from earlier releases)
//   <dir>/<name>.onnx.json            flat, as `piper_tts.download_voices` and
//                                     `piper --download-dir` lay voices out;
//                                     <name> is the identifier
//
// Multi-speaker models get one voice per speaker, identified `<id>#<index>`.
//
// The directories are, in order: every entry of $PIPER_VOICES_PATH (colon
// separated), then the build-time voices_dir, then piper/voices under
// $XDG_DATA_HOME and each of $XDG_DATA_DIRS. The first directory that has
// a voice id wins.
//
// Voices from mush42's piper-rt (`encoder.onnx` + `decoder.onnx` + `<key>.json`
// with `"streaming": true`) need a `y_mask` decoder input that libpiper does
// not provide; they are skipped with a message. Split the regular voice
// instead.

use oxilangtag::LanguageTag;
use serde::Deserialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Deserialize, Default, Debug)]
pub struct AudioConfig {
    pub sample_rate: Option<u32>,
    pub quality: Option<String>,
}

#[derive(Clone, Deserialize, Default, Debug)]
pub struct Language {
    pub code: Option<String>,
}

#[derive(Deserialize, Default, Debug)]
pub struct ModelConfig {
    pub dataset: Option<String>,
    pub key: Option<String>,
    pub language: Option<Language>,
    #[serde(default)]
    pub audio: AudioConfig,
    pub num_speakers: Option<u32>,
    #[serde(default)]
    pub speaker_id_map: HashMap<String, i64>,
}

/// A loadable model, i.e. one .onnx(.json) pair.
#[derive(Clone, Debug, PartialEq)]
pub struct Model {
    pub id: String,
    pub model: PathBuf,
    pub config: PathBuf,
    /// Split into encoder/decoder: libpiper streams sub-sentence chunks.
    pub streaming: bool,
}

/// One entry of the Voices D-Bus property.
#[derive(Clone, Debug, PartialEq)]
pub struct Voice {
    pub name: String,
    pub identifier: String,
    pub sample_rate: u32,
    pub languages: Vec<String>,
}

pub fn voices_dirs(build_time: &str) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(p) = std::env::var("PIPER_VOICES_PATH") {
        dirs.extend(p.split(':').filter(|s| !s.is_empty()).map(PathBuf::from));
    }
    dirs.push(PathBuf::from(build_time));
    let home_data = std::env::var("XDG_DATA_HOME")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var("HOME").ok().map(|h| Path::new(&h).join(".local/share")));
    if let Some(h) = home_data {
        dirs.push(h.join("piper/voices"));
    }
    let data_dirs = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| String::from("/usr/local/share:/usr/share"));
    dirs.extend(
        data_dirs
            .split(':')
            .filter(|s| !s.is_empty())
            .map(|d| Path::new(d).join("piper/voices")),
    );
    let mut seen = std::collections::HashSet::new();
    dirs.retain(|d| seen.insert(d.clone()));
    dirs
}

fn read_config(path: &Path) -> Option<ModelConfig> {
    let file = std::fs::File::open(path).ok()?;
    match serde_json::from_reader(std::io::BufReader::new(file)) {
        Ok(c) => Some(c),
        Err(why) => {
            eprintln!("Failed to parse voice config `{}`: {}", path.display(), why);
            None
        }
    }
}

fn model_for_config(id: String, config: &Path) -> Option<Model> {
    let name = config.file_name()?.to_str()?;
    let stem = name.strip_suffix(".onnx.json")?;
    let dir = config.parent()?;
    let model = dir.join(format!("{stem}.onnx"));
    let encoder = dir.join(format!("{stem}.encoder.onnx"));
    let decoder = dir.join(format!("{stem}.decoder.onnx"));
    let streaming = encoder.is_file() && decoder.is_file();
    // libpiper does not need the full model when the split one is present
    if !model.is_file() && !streaming {
        return None;
    }
    Some(Model { id, model, config: config.to_path_buf(), streaming })
}

fn json_files(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "json") && p.is_file())
        .collect();
    v.sort();
    v
}

/// All models in one voices directory, in identifier order.
pub fn models_in(dir: &Path) -> Vec<Model> {
    let mut out = Vec::new();
    // flat layout
    for cfg in json_files(dir) {
        let Some(name) = cfg.file_name().and_then(|n| n.to_str()) else { continue };
        if let Some(stem) = name.strip_suffix(".onnx.json") {
            if let Some(m) = model_for_config(stem.to_string(), &cfg) {
                out.push(m);
            }
        }
    }
    // one voice per subdirectory
    let mut subdirs: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    subdirs.sort();
    for sub in subdirs {
        let Some(id) = sub.file_name().and_then(|n| n.to_str()).map(String::from) else {
            continue;
        };
        let jsons = json_files(&sub);
        let onnx_jsons: Vec<&PathBuf> = jsons
            .iter()
            .filter(|p| p.to_string_lossy().ends_with(".onnx.json"))
            .collect();
        match onnx_jsons.as_slice() {
            [cfg] => {
                if let Some(m) = model_for_config(id, cfg) {
                    out.push(m);
                }
            }
            [] => {
                if jsons.len() == 1 && sub.join("encoder.onnx").is_file() {
                    eprintln!(
                        "Skipping `{}`: piper-rt voices are not supported by libpiper; \
                         use the regular voice split with piper_tts.split_voice_for_streaming",
                        sub.display()
                    );
                }
            }
            _ => eprintln!("Skipping `{}`: expected one .onnx.json", sub.display()),
        }
    }
    out
}

pub fn find_model(dirs: &[PathBuf], id: &str) -> Option<Model> {
    dirs.iter()
        .flat_map(|d| models_in(d))
        .find(|m| m.id == id)
}

fn normalize_language(s: &str) -> String {
    let s = s.replace('_', "-");
    match LanguageTag::parse_and_normalize(&s) {
        Ok(tag) => String::from(tag.as_str()),
        Err(_) => s,
    }
}

/// Voices offered by one model.
pub fn voices_for(model: &Model) -> Vec<Voice> {
    let Some(cfg) = read_config(&model.config) else { return Vec::new() };
    let key = cfg.key.clone().unwrap_or_else(|| {
        model
            .config
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_suffix(".onnx.json"))
            .unwrap_or(&model.id)
            .to_string()
    });
    // piper voice keys are <lang>_<REGION>-<dataset>-<quality>
    let mut key_parts = key.splitn(3, '-');
    let key_lang = key_parts.next().unwrap_or_default().to_string();
    let key_name = key_parts.next().map(String::from);

    let base = cfg
        .dataset
        .clone()
        .or(key_name)
        .unwrap_or_else(|| model.id.clone());
    let name = match cfg.audio.quality.as_deref() {
        Some(q) if !q.is_empty() => format!("{base} ({})", q.replace('_', "-")),
        _ => base,
    };
    let language = normalize_language(
        &cfg.language
            .and_then(|l| l.code)
            .unwrap_or(key_lang),
    );
    let sample_rate = cfg.audio.sample_rate.unwrap_or(22050);
    let languages = vec![language];

    let mut speakers: Vec<(&String, &i64)> = cfg.speaker_id_map.iter().collect();
    speakers.sort_by_key(|(_, idx)| **idx);
    if speakers.is_empty() || cfg.num_speakers.unwrap_or(1) <= 1 {
        return vec![Voice {
            name,
            identifier: model.id.clone(),
            sample_rate,
            languages,
        }];
    }
    speakers
        .into_iter()
        .map(|(speaker, idx)| Voice {
            name: format!("{name}: ({speaker})"),
            identifier: format!("{}#{}", model.id, idx),
            sample_rate,
            languages: languages.clone(),
        })
        .collect()
}

pub fn all_voices(dirs: &[PathBuf]) -> Vec<Voice> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for dir in dirs {
        for model in models_in(dir) {
            if seen.insert(model.id.clone()) {
                out.extend(voices_for(&model));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn tmpdir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("spp-test-{}-{}", name, std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    const LESSAC: &str = r#"{"audio":{"sample_rate":22050,"quality":"medium"},"espeak":{"voice":"en-us"},
        "num_speakers":1,"speaker_id_map":{},"language":{"code":"en_US"},"dataset":"lessac"}"#;
    const VCTK: &str = r#"{"audio":{"sample_rate":22050,"quality":"medium"},"num_speakers":3,
        "speaker_id_map":{"p239":1,"p236":0,"p264":2},"language":{"code":"en_GB"},"dataset":"vctk",
        "hop_length":256,"piper_version":"1.5.0"}"#;

    #[test]
    fn discovers_both_layouts_and_speakers() {
        let d = tmpdir("layouts");
        fs::create_dir_all(d.join("en_US-lessac-medium")).unwrap();
        fs::write(d.join("en_US-lessac-medium/en_US-lessac-medium.onnx"), b"x").unwrap();
        fs::write(d.join("en_US-lessac-medium/en_US-lessac-medium.onnx.json"), LESSAC).unwrap();
        fs::write(d.join("en_GB-vctk-medium.onnx"), b"x").unwrap();
        fs::write(d.join("en_GB-vctk-medium.onnx.json"), VCTK).unwrap();
        // config without model: ignored
        fs::write(d.join("orphan.onnx.json"), LESSAC).unwrap();

        let v = all_voices(&[d.clone()]);
        let names: Vec<_> = v.iter().map(|v| (v.identifier.as_str(), v.name.as_str(), v.languages[0].as_str())).collect();
        assert_eq!(
            names,
            vec![
                ("en_GB-vctk-medium#0", "vctk (medium): (p236)", "en-GB"),
                ("en_GB-vctk-medium#1", "vctk (medium): (p239)", "en-GB"),
                ("en_GB-vctk-medium#2", "vctk (medium): (p264)", "en-GB"),
                ("en_US-lessac-medium", "lessac (medium)", "en-US"),
            ]
        );
        let m = find_model(&[d.clone()], "en_US-lessac-medium").unwrap();
        assert!(!m.streaming);
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn split_voice_is_streaming_even_without_full_model() {
        let d = tmpdir("split");
        fs::create_dir_all(d.join("v")).unwrap();
        fs::write(d.join("v/x.onnx.json"), LESSAC).unwrap();
        fs::write(d.join("v/x.encoder.onnx"), b"x").unwrap();
        fs::write(d.join("v/x.decoder.onnx"), b"x").unwrap();
        let m = find_model(&[d.clone()], "v").unwrap();
        assert!(m.streaming);
        assert_eq!(m.model, d.join("v/x.onnx"));
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn piper_rt_voices_are_skipped() {
        let d = tmpdir("rt");
        fs::create_dir_all(d.join("en_US-amy+RT-medium")).unwrap();
        fs::write(d.join("en_US-amy+RT-medium/en_US-amy+RT-medium.json"), r#"{"streaming":true}"#).unwrap();
        fs::write(d.join("en_US-amy+RT-medium/encoder.onnx"), b"x").unwrap();
        fs::write(d.join("en_US-amy+RT-medium/decoder.onnx"), b"x").unwrap();
        assert!(all_voices(&[d.clone()]).is_empty());
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn first_directory_wins() {
        let a = tmpdir("first-a");
        let b = tmpdir("first-b");
        for d in [&a, &b] {
            fs::write(d.join("en_US-lessac-medium.onnx"), b"x").unwrap();
            fs::write(d.join("en_US-lessac-medium.onnx.json"), LESSAC).unwrap();
        }
        let m = find_model(&[a.clone(), b.clone()], "en_US-lessac-medium").unwrap();
        assert!(m.model.starts_with(&a));
        assert_eq!(all_voices(&[a.clone(), b.clone()]).len(), 1);
        fs::remove_dir_all(a).unwrap();
        fs::remove_dir_all(b).unwrap();
    }
}
