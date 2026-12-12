//! Embeds the vendored Web Awesome modules (static/vendor/webawesome,
//! written by scripts/vendor-webawesome.py) as a table of files, served
//! at /static/vendor/webawesome/.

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

fn main() {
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
