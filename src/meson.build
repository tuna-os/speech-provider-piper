sources = files(
    'audio.rs',
    'main.rs',
    'piper.rs',
    'synth.rs',
    'text.rs',
    'voices.rs',
)

app_name = meson.project_name()

if get_option('offline')
  offline = '--offline'
else
  offline = ''
endif

voices_dir = get_option('voices_dir')
if voices_dir == ''
  voices_dir = get_option('prefix') / get_option('datadir') / 'piper/voices'
endif

libpiper_dir = get_option('libpiper_dir')
libpiper_rpath = get_option('libpiper_rpath') ? '1' : '0'
espeak_data_dir = get_option('espeak_data_dir')

cargo_args = [meson.project_build_root(),
              meson.project_source_root(),
              '@OUTPUT@',
              app_name,
              voices_dir,
              offline,
              libpiper_dir,
              libpiper_rpath,
              espeak_data_dir]

custom_target('speech-provider-piper',
              build_by_default: true,
              build_always_stale: true,
              input: [sources,
                      meson.project_source_root() / 'Cargo.toml',
                      meson.project_source_root() / 'build.rs'],
              output: app_name,
              console: true,
              install: true,
              install_dir: bindir,
              command: [cargo_script] + cargo_args)
