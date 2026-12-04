#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later

import os
import shutil
import subprocess
import sys

env = os.environ

(MESON_BUILD_ROOT, MESON_SOURCE_ROOT, OUTPUT, APP_BIN, VOICES_DIR, OFFLINE,
 LIBPIPER_DIR, LIBPIPER_RPATH, ESPEAK_DATA_DIR) = sys.argv[1:]

CARGO_TARGET_DIR = os.path.join(MESON_BUILD_ROOT, "target")
env["CARGO_TARGET_DIR"] = CARGO_TARGET_DIR
env["VOICES_DIR"] = VOICES_DIR
if LIBPIPER_DIR:
    env["LIBPIPER_DIR"] = LIBPIPER_DIR
env["LIBPIPER_RPATH"] = LIBPIPER_RPATH
if ESPEAK_DATA_DIR:
    env["ESPEAK_DATA_DIR"] = ESPEAK_DATA_DIR

CMD = ['cargo', 'build', '--release', '--manifest-path', os.path.join(MESON_SOURCE_ROOT, 'Cargo.toml')]
if len(OFFLINE) > 0:
    CMD += [OFFLINE]

result = subprocess.run(CMD, env=env)
if result.returncode != 0:
    sys.exit(result.returncode)
shutil.copy2(os.path.join(CARGO_TARGET_DIR, 'release', APP_BIN), OUTPUT)
