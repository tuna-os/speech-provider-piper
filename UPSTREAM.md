# Upstream PR: project-spiel/speech-provider-piper

Ready to paste as the description of a PR from `tuna-os:libpiper` to
`project-spiel:main`. Nothing has been posted upstream.

---

## Port the provider to libpiper (piper1-gpl)

The provider was built on sonata (eeejay's fork) and `ort` 2.0.0-rc, which
need a nightly Rust old enough to have `ptr_sub_ptr` (renamed in 2025), and
an onnxruntime 1.17 download from a third-party CDN. Piper's maintained
engine is now [OHF-Voice/piper1-gpl](https://github.com/OHF-Voice/piper1-gpl),
which ships **libpiper**, a C API. This PR moves the provider onto it.

### What changes

- **Engine**: libpiper through a small hand-written FFI module
  (`src/piper.rs`; no maintained binding exists on crates.io; `piper1-rs`
  0.1.0 predates the current API). A unit test checks the Rust struct
  layouts against `piper.h`. Builds on stable Rust; no sonata, ort, sonic or
  espeak-ng fork.
- **D-Bus interface unchanged**: same name, path, `Synthesize`, `Voices`,
  `Name`, output format and voice identifiers. Voice names now include the
  quality (`lessac (medium)`), since several qualities share a dataset name.
- **Voices**: the current piper1-gpl format (`<name>.onnx` +
  `<name>.onnx.json`, including the new fields such as `hop_length`), in
  the existing one-voice-per-directory layout (the Flatpak extensions) and in
  the flat layout `piper_tts.download_voices` writes. Directories:
  `$PIPER_VOICES_PATH`, the build-time voices dir, `piper/voices` under the
  XDG data dirs. Config fields are all optional now.
- **Streaming**: voices split with
  `python3 -m piper_tts.split_voice_for_streaming` stream sub-sentence chunks
  (first audio of a long paragraph: 86–138 ms instead of 400–1362 ms). Other
  voices are cut into sentences by the provider, which also gives exact
  sentence events.
- **Fast cancel**: the request thread polls the pipe for POLLERR before every
  libpiper call and every 4 KiB of audio, so a cancelled utterance stops
  within one chunk; before, the RT voices kept computing for ~1 s after a
  cancel. A small per-voice synthesizer pool lets the next utterance start
  while a cancelled chunk finishes.
- **SSML** handled by the provider: `mark` (new: `EVENTS_SSML_MARK`), `break`
  (new: `SSML_BREAK`), `say-as` characters/telephone, `sub`, `s`/`p`.
- **Pitch** by length scale plus resampling (libpiper has no pitch control).
- **Audio is written in 4 KiB chunks**: 8 KiB writes exceed `PIPE_BUF`, and
  libspeechprovider's reader does not retry short reads, which truncated
  long utterances at random (see below).
- **piper-rt voices** (mush42) are no longer supported: their decoder needs a
  `y_mask` input libpiper does not provide. They are skipped with a message,
  and the voice manifest generator no longer produces them.
- **Flatpak**: builds libpiper v1.9.0 (its CMake needs network to fetch
  espeak-ng, open_jtalk and onnxruntime), pins libspeechprovider 1.0.3, and
  uses the stable Rust SDK extension. Cargo sources regenerated.
- **Licence**: GPL-3.0-or-later stated in `Cargo.toml` and `meson.build`, as
  in the metainfo; libpiper is GPL-3.0-or-later, so the combination is fine.
- Tests: `meson test` runs the Rust unit tests and, with
  `-Dtest_voices_dir=`, a D-Bus test through libspiel (audio, sentence and
  mark events, rate, pitch, cancel). `tools/bench.sh` measures latency.

### Latency (median of 5, warm, 12-core x86_64, CPU)

| | short | long paragraph | next utterance after a cancel | provider CPU after cancel |
|---|---|---|---|---|
| before, lessac medium | 71 ms | 1362 ms | 57–76 ms | 0–4 ms |
| before, amy RT medium | 189 ms | 400 ms | 152–159 ms | 1036–1356 ms |
| after, lessac medium | 42 ms | 452 ms | 38–44 ms | 0 ms |
| after, lessac medium split | 26 ms | 138 ms | 31–33 ms | 0–34 ms |
| after, amy medium split | 26 ms | 86 ms | 122–128 ms* | 0 ms |

\* includes ~100 ms of leading silence in amy's first chunk.

### Related issues elsewhere (not in this PR)

- libspeechprovider: `speech_provider_stream_reader_*` do one `read()` per
  field and ignore short reads; a write larger than `PIPE_BUF` can be read
  in parts and desynchronises the stream. `docs/libspeechprovider-short-reads.patch`
  makes the reader loop; with it the old provider no longer truncates.
- libspeechprovider `main` renamed the library to `libspeech-provider.so`;
  the Rust bindings (`project-spiel/rust-bindings`) still link
  `speech-provider-1.0`, so Rust providers only build against 1.0.3.
- libspiel: `mark-reached` is emitted with a NULL name: `spiel-speaker.c`
  reads the field `name`, `spiel-provider-src.c` posts `mark_name`.
- libpiper: espeak-ng is initialised per synthesizer and terminated by
  `piper_free`, which breaks every other synthesizer in the process; there is
  no way to abort a running chunk (onnxruntime `RunOptions::SetTerminate`),
  and a voice's sessions cannot be shared between concurrent utterances.
