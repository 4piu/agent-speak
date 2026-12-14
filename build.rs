//! Embeds the vendored Web Awesome modules (static/vendor/webawesome,
//! written by scripts/vendor-webawesome.py) as a table of files, served
//! at /static/vendor/webawesome/, and fingerprints static/ as
//! `ASSETS_VERSION`: the web pages load their files from
//! /assets/<version>/, so a new build is never served from an old cache.

use std::{env, fs, path::Path};

fn collect(root: &Path, folder: &Path, files: &mut Vec<String>) {
    let mut entries: Vec<_> = fs::read_dir(folder)
        .expect("static/vendor/webawesome is readable")
        .map(|entry| entry.expect("a readable entry").path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            collect(root, &path, files);
        } else if matches!(
            path.extension().and_then(|extension| extension.to_str()),
            Some("js" | "css")
        ) {
            let relative = path.strip_prefix(root).expect("inside the root");
            files.push(relative.to_string_lossy().replace('\\', "/"));
        }
    }
}

/// FNV-1a over every file under `folder`: its path and its bytes.
fn fingerprint(root: &Path, folder: &Path, hash: &mut u64) {
    let mut entries: Vec<_> = fs::read_dir(folder)
        .expect("static is readable")
        .map(|entry| entry.expect("a readable entry").path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            fingerprint(root, &path, hash);
            continue;
        }
        let name = path.strip_prefix(root).expect("inside the root");
        let bytes = fs::read(&path).expect("a readable file");
        for byte in name.to_string_lossy().bytes().chain(bytes) {
            *hash ^= u64::from(byte);
            *hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    }
}

fn main() {
    let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("static");
    println!("cargo:rerun-if-changed={}", assets.display());
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    fingerprint(&assets, &assets, &mut hash);
    println!(
        "cargo:rustc-env=ASSETS_VERSION={:012x}",
        hash & 0xffff_ffff_ffff
    );

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("static/vendor/webawesome");
    println!("cargo:rerun-if-changed={}", root.display());
    let mut files = Vec::new();
    collect(&root, &root, &mut files);
    let mut table = String::from("pub static FILES: &[(&str, &str)] = &[\n");
    for file in &files {
        table.push_str(&format!(
            "    ({file:?}, include_str!({:?})),\n",
            root.join(file).display().to_string()
        ));
    }
    table.push_str("];\n");
    let out = Path::new(&env::var("OUT_DIR").expect("OUT_DIR is set")).join("webawesome.rs");
    fs::write(out, table).expect("OUT_DIR is writable");
}
