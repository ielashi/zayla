//! Build the frontend with `bun build` into the build's output folder, where
//! `frontend.rs` embeds it. The frontend stays TypeScript (ADR 0005); its
//! dependencies come from `bun install` at the repository's root.

use std::path::{Path, PathBuf};
use std::process::Command;

/// The icons `public/manifest.webmanifest` names by fixed paths, which the
/// bundler doesn't follow, so they are copied beside the bundle.
const MANIFEST_ICONS: &[&str] = &["icon-192.png", "icon-512.png", "icon.svg"];

fn main() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("frontend");
    for watched in [
        "index.html",
        "frontend.ts",
        "styles",
        "public",
        "src",
        "package.json",
        "bun.lock",
    ] {
        println!("cargo::rerun-if-changed={}", repo.join(watched).display());
    }

    let _ = std::fs::remove_dir_all(&out);
    let status = Command::new("bun")
        .current_dir(&repo)
        .args([
            "build",
            "./index.html",
            "--minify",
            "--public-path",
            "/",
            "--outdir",
        ])
        .arg(&out)
        .env("NODE_ENV", "production")
        .status()
        .unwrap_or_else(|e| panic!("bun build couldn't run ({e}); is Bun installed?"));
    assert!(
        status.success(),
        "bun build failed; has `bun install` been run?"
    );
    for icon in MANIFEST_ICONS {
        std::fs::copy(repo.join("public").join(icon), out.join(icon))
            .unwrap_or_else(|e| panic!("copying public/{icon}: {e}"));
    }
}
