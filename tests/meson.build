cargo = find_program('cargo')
cargo_env = environment()
if get_option('libpiper_dir') != ''
  cargo_env.set('LIBPIPER_DIR', get_option('libpiper_dir'))
endif
cargo_env.set('CARGO_TARGET_DIR', meson.project_build_root() / 'target')
cargo_env.set('VOICES_DIR', 'voices')

# Unit tests: text segmentation and SSML, voice discovery, pitch resampler,
# and the FFI struct layouts against piper.h.
test('cargo-test', cargo,
  args: ['test', '--release', '--manifest-path', meson.project_source_root() / 'Cargo.toml'],
  env: cargo_env,
  timeout: 900,
  suite: 'unit')

# D-Bus test through libspiel: needs a voice (-Dtest_voices_dir=...), the
# Spiel GObject introspection data and python3-gi.
python = find_program('python3', required: false)
if python.found() and get_option('test_voices_dir') != ''
  test('dbus', find_program('test-provider.sh'),
    args: [meson.project_build_root() / 'src' / 'speech-provider-piper',
           get_option('test_voices_dir'),
           meson.current_source_dir() / 'test_provider.py'],
    timeout: 300,
    suite: 'integration',
    is_parallel: false)
endif
