// SPDX-License-Identifier: GPL-3.0-or-later
//
// Build-time configuration:
//
//   VOICES_DIR        default voices directory (default: "voices")
//   LIBPIPER_DIR      libpiper install prefix (with include/piper.h and
//                     lib/libpiper.so). When unset, the system search path is
//                     used. When set, an rpath to $LIBPIPER_DIR/lib is added
//                     unless LIBPIPER_RPATH=0.
//   ESPEAK_DATA_DIR   espeak-ng-data directory matching libpiper's built-in
//                     espeak-ng (default: $LIBPIPER_DIR/share/espeak-ng-data,
//                     or empty to let libpiper look next to itself). Can be
//                     overridden at run time with $PIPER_ESPEAK_DATA.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let voices_dir = env::var("VOICES_DIR").unwrap_or_else(|_| String::from("voices"));
    fs::write(out_dir.join("voices_path.txt"), voices_dir).unwrap();

    let libpiper_dir = env::var_os("LIBPIPER_DIR").map(PathBuf::from);
    let mut include_dirs: Vec<PathBuf> = Vec::new();
    if let Some(dir) = &libpiper_dir {
        let lib = dir.join("lib");
        println!("cargo::rustc-link-search=native={}", lib.display());
        if env::var("LIBPIPER_RPATH").map_or(true, |v| v != "0") {
            // DT_RPATH rather than DT_RUNPATH, so that it also applies to
            // libpiper's own dependency on the libonnxruntime next to it.
            println!("cargo::rustc-link-arg=-Wl,--disable-new-dtags");
            println!("cargo::rustc-link-arg=-Wl,-rpath,{}", lib.display());
        }
        include_dirs.push(dir.join("include"));
    }
    println!("cargo::rustc-link-lib=dylib=piper");

    let espeak_data = env::var("ESPEAK_DATA_DIR").ok().unwrap_or_else(|| {
        libpiper_dir
            .as_ref()
            .map(|d| d.join("share/espeak-ng-data"))
            .filter(|p| p.is_dir())
            .map(|p| p.display().to_string())
            .unwrap_or_default()
    });
    fs::write(out_dir.join("espeak_data_path.txt"), espeak_data).unwrap();

    // ABI probe for the FFI unit test (src/piper.rs)
    let mut cc = cc::Build::new();
    cc.file("tests/abi.c");
    for d in &include_dirs {
        cc.include(d);
    }
    if include_dirs.iter().all(|d| !Path::new(d).join("piper.h").exists()) {
        cc.include("/usr/include");
    }
    cc.compile("spp_abi");

    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=tests/abi.c");
    println!("cargo::rerun-if-env-changed=VOICES_DIR");
    println!("cargo::rerun-if-env-changed=LIBPIPER_DIR");
    println!("cargo::rerun-if-env-changed=LIBPIPER_RPATH");
    println!("cargo::rerun-if-env-changed=ESPEAK_DATA_DIR");
}
