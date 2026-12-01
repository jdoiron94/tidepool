# Meson installs what Cargo can't: the binary plus the launcher and D-Bus service file that
# desktop integration needs (ADR-0007). `cargo run` is enough for everything else.
project(
  'tidepool',
  version: '0.1.0',
  license: 'GPL-3.0-or-later',
  meson_version: '>= 1.1',
)

app_id = 'io.github.jdoiron94.Tidepool'
prefix = get_option('prefix')
bindir = prefix / get_option('bindir')
datadir = prefix / get_option('datadir')

subdir('data')

cargo = find_program('cargo')
cargo_target_dir = meson.project_build_root() / 'target'
cargo_options = [
  '--manifest-path', meson.project_source_root() / 'Cargo.toml',
  '--target-dir', cargo_target_dir,
  '--package', meson.project_name(),
  '--locked',
]
if get_option('profile') == 'release'
  cargo_options += '--release'
  rust_target = 'release'
else
  rust_target = 'debug'
endif

custom_target(
  'cargo-build',
  build_by_default: true,
  build_always_stale: true,
  output: meson.project_name(),
  console: true,
  install: true,
  install_dir: get_option('bindir'),
  command: [
    cargo, 'build', cargo_options,
    '&&', 'cp', cargo_target_dir / rust_target / meson.project_name(), '@OUTPUT@',
  ],
)
