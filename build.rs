//! Embeds the built admin UI (`web/dist`, made by `make ui`) into the binary.
//!
//! Generates `$OUT_DIR/admin_assets.rs`: one `Asset` per file, with its URL, content type and
//! whether it may be cached for good. The build stops with instructions when the UI hasn't been
//! built, so a binary with a missing UI is never produced. It never runs npm itself: Rust builds
//! don't need Node or network access implicitly.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::{env, fs};

const DIST: &str = "web/dist";
/// Files the server itself relies on (the app, and the favicon it answers /favicon.ico with).
const REQUIRED: &[&str] = &["index.html", "icon-192.png"];

fn main() {
    println!("cargo::rerun-if-changed={DIST}");
    let root = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("set by cargo"));
    let dist = root.join(DIST);
    if let Some(missing) = REQUIRED.iter().find(|f| !dist.join(f).is_file()) {
        println!(
            "cargo::error=the admin UI isn't built ({DIST}/{missing} is missing). \
             Run `make ui` (or: cd web && npm ci && npm run build), then build again."
        );
        return;
    }

    let mut files = Vec::new();
    collect(&dist, &mut files);
    files.sort();

    let mut out = String::from("const ADMIN_ASSETS: &[Asset] = &[\n");
    for file in files {
        let rel = file
            .strip_prefix(&dist)
            .expect("collected under dist")
            .to_str()
            .unwrap_or_else(|| panic!("non-UTF-8 file name in {DIST}: {}", file.display()))
            .replace('\\', "/");
        let Some(content_type) = content_type(&rel) else {
            println!(
                "cargo::error={DIST}/{rel}: no content type for this kind of file; add it to \
                 build.rs rather than serve it with a guessed one"
            );
            return;
        };
        // index.html is the app itself, served at /admin; the rest under /admin/.
        let url = if rel == "index.html" {
            "/admin".to_owned()
        } else {
            format!("/admin/{rel}")
        };
        // why: Vite puts content-hashed files under assets/, so a new build gets new URLs and
        // these can be cached for good; anything else (index.html, icons) may change in place.
        let immutable = rel.starts_with("assets/");
        writeln!(
            out,
            "    Asset {{ url: {url:?}, content_type: {content_type:?}, body: include_bytes!({path:?}), immutable: {immutable} }},",
            path = file.display().to_string(),
        )
        .expect("writing to a String");
    }
    out.push_str("];\n");
    let target = PathBuf::from(env::var("OUT_DIR").expect("set by cargo")).join("admin_assets.rs");
    fs::write(&target, out).unwrap_or_else(|e| panic!("writing {}: {e}", target.display()));
}

fn collect(dir: &Path, files: &mut Vec<PathBuf>) {
    let entries = fs::read_dir(dir).unwrap_or_else(|e| panic!("reading {}: {e}", dir.display()));
    for entry in entries {
        let path = entry.expect("directory entry").path();
        if path.is_dir() {
            collect(&path, files);
        } else {
            files.push(path);
        }
    }
}

fn content_type(name: &str) -> Option<&'static str> {
    Some(match name.rsplit('.').next()? {
        "html" => "text/html; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "webmanifest" => "application/manifest+json",
        "txt" => "text/plain; charset=utf-8",
        "json" => "application/json",
        "woff2" => "font/woff2",
        _ => return None,
    })
}
