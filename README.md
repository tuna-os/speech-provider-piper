# A Piper Speech Provider

A [Spiel](https://github.com/project-spiel) speech provider for
[Piper](https://github.com/OHF-Voice/piper1-gpl) neural voices. It runs on
**libpiper**, the C API of piper1-gpl, and implements
`org.freedesktop.Speech.Provider` (libspeechprovider's interface) at
`ai.piper.Speech.Provider`, so every libspiel client (Orca, WebKit,
speechd-spiel, ...) can use Piper voices.

## Building

Dependencies:

- **libpiper** from piper1-gpl (tested with v1.9.0). It is built with CMake
  from `libpiper/` in the piper1-gpl tree, and brings its own espeak-ng
  (statically linked), its `espeak-ng-data`, and onnxruntime 1.22:

  ```sh
  git clone -b v1.9.0 https://github.com/OHF-Voice/piper1-gpl
  cmake -S piper1-gpl/libpiper -B libpiper-build -DCMAKE_BUILD_TYPE=Release \
        -DCMAKE_INSTALL_PREFIX=/opt/libpiper
  cmake --build libpiper-build && cmake --install libpiper-build
  ```

  At configure time its CMake fetches espeak-ng and open_jtalk (git, pinned)
  and onnxruntime from NuGet (SHA256-checked), unless `-DONNXRUNTIME_DIR` or
  a CMake-findable onnxruntime is given.
- **libspeechprovider** 1.0.3 (`SPEECHPROVIDER_1_0_3`). Its `main` branch
  renamed the library to `libspeech-provider.so`, while the Rust bindings
  this provider uses link `speech-provider-1.0`.
- Rust (stable, 1.80 or newer), cargo, meson, a C compiler (for an ABI check
  of `piper.h`).

```sh
meson setup build -Dlibpiper_dir=/opt/libpiper
meson compile -C build
meson test -C build            # add -Dtest_voices_dir=DIR for the D-Bus test
meson install -C build
```

Meson options:

| option | default | |
|---|---|---|
| `libpiper_dir` | empty (system search path) | prefix with `include/piper.h` and `lib/libpiper.so` |
| `libpiper_rpath` | `true` | add an rpath to `<libpiper_dir>/lib` (DT_RPATH, so it also finds the `libonnxruntime` next to libpiper) |
| `espeak_data_dir` | `<libpiper_dir>/share/espeak-ng-data` if present | espeak-ng data **from the libpiper build**; it must match libpiper's built-in espeak-ng |
| `voices_dir` | `<datadir>/piper/voices` | default voices directory |
| `offline` | `false` | `cargo --offline` (vendored sources, e.g. Flatpak) |
| `test_voices_dir` | empty | voices for the D-Bus integration test |

To run without installing: `meson devenv -C build` then
`./src/speech-provider-piper`.

## Voices

Voices are piper1-gpl voices: `<name>.onnx` and `<name>.onnx.json`. The
provider searches, in order, every directory in `$PIPER_VOICES_PATH`
(colon separated), the build-time `voices_dir`, then `piper/voices` under
`$XDG_DATA_HOME` and each of `$XDG_DATA_DIRS`; the first directory that has
a voice identifier wins. Two layouts are recognised:

- `<dir>/<id>/<name>.onnx.json`: one voice per directory, as the Flatpak
  voice extensions install them. `<id>` is the voice identifier, as before.
- `<dir>/<name>.onnx.json`: flat, as `python3 -m piper_tts.download_voices`
  writes them. `<name>` is the identifier.

Multi-speaker voices offer one voice per speaker (`<id>#<speaker index>`).

**Streaming.** A voice split into an encoder and a decoder streams audio in
sub-sentence chunks, so speech starts long before the sentence is
synthesized:

```sh
python3 -m piper_tts.split_voice_for_streaming /path/to/en_US-lessac-medium.onnx
# writes en_US-lessac-medium.encoder.onnx and .decoder.onnx next to it
```

libpiper uses the split model when both files sit next to `<name>.onnx`
(the full model may then be removed). Unsplit voices return one chunk per
sentence; the provider cuts text into sentences itself, so long text still
starts after the first sentence.

The old "RT" voices from mush42's piper-rt (`encoder.onnx`, `decoder.onnx`,
`"streaming": true`) are not supported: their decoder needs a `y_mask` input
that libpiper does not provide. They are skipped with a message; split the
regular voice instead.

## Behaviour

- **Interface**: unchanged: `Synthesize(h fd, s text, s voice_id, d pitch,
  d rate, b is_ssml, s language)`, `Voices` (`a(ssstas)`), `Name`. Output is
  `audio/x-spiel,format=S16LE,channels=1,rate=<voice rate>`. Voice names now
  include the quality (`lessac (medium)`); identifiers are unchanged.
- **Events**: a sentence event before each sentence (character range in the
  utterance) and SSML `<mark/>` events, in the stream with the audio.
- **SSML**: `say-as` (characters, spell-out, telephone), `sub`, `break`, `s`,
  `p`, `mark`; other elements are read as text. Malformed SSML is read with
  its tags stripped.
- **Rate**: libpiper's length scale. **Pitch**: libpiper has none; the
  provider synthesizes `p` times longer and resamples by `p` (Spiel pitch 0..2
  maps to half an octave down..up). Volume is applied by libspiel.
- **Cancel**: libspiel cancels by closing the pipe. The provider checks the
  pipe (`poll`, POLLERR) before every libpiper call and every 4 KiB of audio,
  so it stops within one libpiper chunk, and the synthesizer is free again.
- **Concurrency**: libpiper's phonemizer (espeak-ng) is process-global and
  not thread-safe, so phonemization is serialised; inference runs in
  parallel. Each voice keeps a small pool of synthesizers (up to
  `$PIPER_PROVIDER_MAX_SYNTHS`, default 2) so that the utterance after a
  cancel does not wait for the cancelled one's chunk.

Environment: `PIPER_VOICES_PATH`, `PIPER_ESPEAK_DATA` (overrides the
build-time espeak-ng data), `PIPER_PROVIDER_MAX_SYNTHS`,
`PIPER_PROVIDER_DEBUG=1` (timings and events on stderr).

## Latency

`tools/bench.sh` measures through libspiel on a private bus (sink probe,
time to the first audible sample). Medians of 5 runs, 12-core x86_64 VM,
no GPU, warm model. "Before" is the previous provider (sonata, ort
2.0.0-rc, onnxruntime 1.17); "after" is this one (libpiper 1.9.0,
onnxruntime 1.22).

| | short | medium | long (1st sentence 230 chars) | provider CPU after a cancel | first audio of the next utterance after a cancel |
|---|---|---|---|---|---|
| before: lessac medium | 71 ms | 181 ms | 1362 ms | 0–4 ms ¹ | 57–76 ms |
| before: amy RT medium (piper-rt) | 189 ms | 194 ms | 400 ms | 1036–1356 ms | 152–159 ms ² |
| after: lessac medium | 42 ms | 79 ms | 452 ms | 0 ms | 38–44 ms |
| after: lessac medium, split | 26 ms | 35 ms | 138 ms | 0–34 ms | 31–33 ms |
| after: amy medium, split | 26 ms | 37 ms | 86 ms | 0 ms | 122–128 ms ² |

Cancel itself (libspiel's `cancel()` to `utterance-canceled`) is under 1 ms
in every case; it does not depend on the provider. "CPU after a cancel" is
how long the provider process keeps computing once the pipe is closed (the
time it competes with the next utterance).

¹ the old provider synthesized all sentences in parallel up front, so
little was left to stop; it also lost audio (see below).
² includes ~100 ms of leading silence in amy's first chunk, played in real
time before the first audible sample.

The old provider also truncated long utterances (2–22 s of 22 s, varying run
to run): it wrote 8 KiB audio chunks, larger than `PIPE_BUF`, and
libspeechprovider's reader does not retry short reads. This provider writes
at most 4 KiB at a time. `docs/libspeechprovider-short-reads.patch` fixes
the reader.

## Licence

GPL-3.0-or-later (see `LICENSE`), as the metainfo already stated. libpiper
and the espeak-ng it links statically are GPL-3.0-or-later, onnxruntime is
MIT, so the combined provider is GPL-3.0-or-later. Voices are not covered by
this licence: each Piper voice has its own terms (its `MODEL_CARD`); see
piper1-gpl's `docs/LICENSING.md`.
