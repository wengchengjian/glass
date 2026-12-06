//! Build script for `glass-master`.
//!
//! With `--features embed-static`, walks `../../static` and emits an `ASSETS`
//! table so the frontend can be compiled into the binary for single-file
//! distribution. Without the feature this script is a no-op.

use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // `option_env!("GLASS_BUILD_ID")` is only read when this crate recompiles, and cargo
    // does not track env vars on its own. Without this a cached build keeps reporting the
    // previous deployment's id, defeating stale-tab detection.
    println!("cargo:rerun-if-env-changed=GLASS_BUILD_ID");
    if std::env::var_os("CARGO_FEATURE_EMBED_STATIC").is_none() {
        return;
    }

    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("manifest dir"));
    let static_dir = manifest.join("../../static");
    println!("cargo:rerun-if-changed={}", static_dir.display());

    let mut files = Vec::new();
    collect(&static_dir, &static_dir, &mut files);
    files.sort();

    let mut out = String::from("&[\n");
    for rel in &files {
        // `include_bytes!` needs a path literal; forward slashes work on all hosts.
        let abs = static_dir.join(rel).to_string_lossy().replace('\\', "/");
        let key = rel.to_string_lossy().replace('\\', "/");
        out.push_str(&format!("    ({key:?}, include_bytes!({abs:?})),\n"));
    }
    out.push_str("]\n");

    let dest = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR")).join("embedded_static.rs");
    std::fs::write(&dest, out).expect("write embedded_static.rs");
}

fn collect(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(root, &path, out);
        } else if let Ok(rel) = path.strip_prefix(root) {
            out.push(rel.to_path_buf());
        }
    }
}
