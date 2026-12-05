//! Builds the React frontend in `web/`, leaves the raw Vite output in `web/dist`,
//! and stages a Brotli-compressed mirror of it under `$OUT_DIR/ui` for `rust_embed`
//! to bake into the binary.
//!
//! # Failure policy
//!
//! A frontend build that is attempted and fails panics, so `cargo build` fails
//! rather than shipping a binary with no web UI.
//!
//! # Escape hatch
//!
//! Setting [`DISABLE_ENV`] to any non-empty value skips the frontend build. Every
//! path marks the binary: `not_built` when there is no `dist/`, `stale` when a
//! previous one is embedded. `web_assets::ui_build_state` reads the marker back.

use std::path::Path;
use std::process::Command;

use brotli::enc::BrotliEncoderParams;

/// Set this to any non-empty value to skip the frontend build entirely.
const DISABLE_ENV: &str = "DUX_DISABLE_UI_BUILD";

/// The marker stamped into the binary on every path, read back by
/// `web_assets::ui_build_state`; it beats any ambient value of the same name.
const STATE_ENV: &str = "DUX_UI_BUILD_STATE";

/// Stamp the UI build state into the binary; a `cargo:rustc-env` overrides any
/// ambient value of the same name.
fn mark_state(state: &str) {
    println!("cargo:rustc-env={STATE_ENV}={state}");
}

/// Sentinel in `NOT_BUILT_PAGE`, so a later build can tell this script's own
/// notice page from a real build.
const NOT_BUILT_SENTINEL: &str = "dux-ui-not-built-notice";

/// The page embedded when the frontend build was deliberately skipped and no
/// built `dist/` exists. It is not the SPA shell: no `id="root"`, no hashed asset.
const NOT_BUILT_PAGE: &str = r#"<!doctype html>
<!-- dux-ui-not-built-notice -->
<html lang="en">
  <head>
    <meta charset="utf-8" />
    <meta name="viewport" content="width=device-width, initial-scale=1" />
    <title>dux: web UI not built</title>
    <style>
      :root { color-scheme: dark light; }
      body {
        margin: 0; min-height: 100vh; display: grid; place-items: center;
        padding: 2rem; background: #0a0a0a; color: #e5e5e5;
        font: 15px/1.6 ui-sans-serif, system-ui, sans-serif;
      }
      main { max-width: 40rem; }
      h1 { font-size: 1.35rem; margin: 0 0 1rem; }
      code, pre { font-family: ui-monospace, SFMono-Regular, Menlo, monospace; }
      pre {
        background: #171717; border: 1px solid #262626; border-radius: 6px;
        padding: 0.75rem 1rem; overflow-x: auto;
      }
      p { margin: 0 0 1rem; }
      .muted { color: #a3a3a3; }
    </style>
  </head>
  <body>
    <main>
      <h1>The dux web UI was not built into this binary</h1>
      <p>
        This binary was compiled with <code>DUX_DISABLE_UI_BUILD</code> set, so the
        React frontend was never built and there is nothing to serve here. The
        terminal UI (<code>dux</code> with no arguments) is unaffected.
      </p>
      <p>To get the web UI, rebuild without the escape hatch:</p>
      <pre>cd crates/dux-web/web &amp;&amp; npm ci
cargo build --release</pre>
      <p class="muted">
        Installed dux from a release archive, npm, or the install script and still
        seeing this page? That is a packaging bug, not something you can fix
        locally. Please report it.
      </p>
    </main>
  </body>
</html>
"#;

// The compressible-extension list and `compressible_path`, shared with the
// serving side; `include!` because a build script cannot depend on the crate it builds.
include!("src/compressible_exts.rs");

fn main() {
    let web = Path::new("web");
    println!("cargo:rerun-if-changed=web/src");
    // The shared compressible-extension list this script include!s; an edit is a build input.
    println!("cargo:rerun-if-changed=src/compressible_exts.rs");
    println!("cargo:rerun-if-changed=web/public");
    println!("cargo:rerun-if-changed=web/index.html");
    println!("cargo:rerun-if-changed=web/package.json");
    println!("cargo:rerun-if-changed=web/package-lock.json");
    println!("cargo:rerun-if-changed=web/vite.config.ts");
    // The rest of the build's inputs: a tsconfig edit changes the output, the lint
    // config can fail `npm run build`, and web/scripts holds the invoked scripts.
    println!("cargo:rerun-if-changed=web/tsconfig.json");
    println!("cargo:rerun-if-changed=web/tsconfig.app.json");
    println!("cargo:rerun-if-changed=web/tsconfig.node.json");
    println!("cargo:rerun-if-changed=web/eslint.config.js");
    println!("cargo:rerun-if-changed=web/scripts");
    // KNOWN GAP: the embed reads `$OUT_DIR/ui`, not `web/dist`: `rerun-if-changed` cannot
    // watch a generated directory, so `stage_dist` mirrors dist there; `rerun-if-env-changed` keeps hatch toggles from caching.
    println!("cargo:rerun-if-env-changed={DISABLE_ENV}");

    let dist = web.join("dist");
    let dist_index = dist.join("index.html");
    let staged = staged_dir();

    if hatch_set() {
        skip_frontend_build(&dist, &dist_index);
        stage_dist(&dist, &staged);
        return;
    }

    // Rebuild whenever this script runs; `rerun-if-changed` above gates when that is.
    // Dependencies are reinstalled when the lockfile is newer than npm's install snapshot.
    if deps_stale(web)
        && run(web, "npm", &["ci"]).is_none()
        && run(web, "npm", &["install"]).is_none()
    {
        fail(
            "installing the frontend dependencies failed (`npm ci` and `npm install` both failed)",
        );
    }
    if run(web, "npm", &["run", "build"]).is_none() {
        fail("the frontend build failed (`npm run build`)");
    }
    if !dist_index.exists() {
        fail("the frontend build reported success but left no web/dist/index.html");
    }

    // A real build: say so, so an ambient `DUX_UI_BUILD_STATE` cannot make the
    // test suite skip a genuine build.
    mark_state("built");

    // Stage the Brotli-compressed mirror rust-embed reads, after Vite writes the
    // raw files.
    stage_dist(&dist, &staged);
}

/// Where the embedded copy is staged: `$OUT_DIR/ui`, matching the `folder`
/// attribute in `web_assets.rs`; `ui` because rust-embed walks the whole `$OUT_DIR`.
fn staged_dir() -> std::path::PathBuf {
    let out_dir = std::env::var_os("OUT_DIR")
        .unwrap_or_else(|| panic!("dux-web: cargo did not set OUT_DIR for the build script"));
    Path::new(&out_dir).join("ui")
}

/// Whether the escape hatch is engaged: any non-empty value counts, and an empty
/// one is unset.
fn hatch_set() -> bool {
    std::env::var_os(DISABLE_ENV).is_some_and(|value| !value.is_empty())
}

/// Abort the Rust build, naming what to run; `panic!` is how a build script fails.
fn fail(what: &str) -> ! {
    panic!(
        "dux-web: {what}.\n\
         The web UI is compiled into the dux binary, so this is a hard build failure \
         rather than a warning.\n\
         To see the npm/tsc/Vite error, run: cargo build -vv -p dux-web\n\
         To reproduce it directly, run: cd crates/dux-web/web && npm ci && npm run build\n\
         If you only work on the Rust side and do not need the web UI, set \
         {DISABLE_ENV}=1 to skip the frontend build (the binary then serves a \
         \"web UI not built\" notice page instead of the app)."
    );
}

/// The deliberate-skip path: embed an existing `dist/` unchanged, or write the
/// notice page, and mark the binary either way as carrying no fresh build.
fn skip_frontend_build(dist: &Path, dist_index: &Path) {
    if dist_index.exists() && !is_not_built_notice(dist_index) {
        mark_state("stale");
        println!(
            "cargo:warning=dux-web: {DISABLE_ENV} is set, so the frontend build was skipped. \
             Embedding the existing web/dist, which may be ARBITRARILY stale. This binary is \
             marked as carrying no fresh web UI: `dux server` says so in its startup banner and \
             in dux.log, and the static-serving tests skip rather than assert against it. Unset \
             {DISABLE_ENV} to rebuild it."
        );
        return;
    }
    std::fs::create_dir_all(dist)
        .and_then(|()| std::fs::write(dist_index, NOT_BUILT_PAGE))
        .unwrap_or_else(|err| {
            panic!(
                "dux-web: could not write the notice page to \"{}\": {err}",
                dist_index.display()
            )
        });
    mark_state("not_built");
    println!(
        "cargo:warning=dux-web: {DISABLE_ENV} is set and web/dist is empty, so this binary has NO \
         web UI. Server mode will serve a notice page explaining that. The terminal UI is \
         unaffected. Unset {DISABLE_ENV} to build the web UI in."
    );
}

/// Whether `node_modules` is missing or older than the dependency manifests,
/// judged by npm's `.package-lock.json` install snapshot.
fn deps_stale(web: &Path) -> bool {
    let snapshot = web.join("node_modules").join(".package-lock.json");
    let Ok(snapshot_mtime) = std::fs::metadata(&snapshot).and_then(|m| m.modified()) else {
        return true;
    };
    ["package.json", "package-lock.json"]
        .iter()
        .any(|manifest| {
            std::fs::metadata(web.join(manifest))
                .and_then(|m| m.modified())
                .is_ok_and(|mtime| mtime > snapshot_mtime)
        })
}

/// Whether `index.html` is this script's notice page; the sentinel is looked for
/// in the inflated bytes too, for a dist gzipped in place by an older build.
fn is_not_built_notice(dist_index: &Path) -> bool {
    let Ok(bytes) = std::fs::read(dist_index) else {
        return false;
    };
    let bytes = if bytes.starts_with(&[0x1f, 0x8b]) {
        use std::io::Read;

        use flate2::read::GzDecoder;

        let mut out = Vec::new();
        if GzDecoder::new(&bytes[..]).read_to_end(&mut out).is_err() {
            return false;
        }
        out
    } else {
        bytes
    };
    String::from_utf8_lossy(&bytes).contains(NOT_BUILT_SENTINEL)
}

/// Mirror `dist` into the staging directory rust-embed reads, Brotli-compressing the
/// text assets; the directory is removed first so no dropped chunk lingers in the binary.
fn stage_dist(dist: &Path, staged: &Path) {
    if let Err(err) = std::fs::remove_dir_all(staged)
        && err.kind() != std::io::ErrorKind::NotFound
    {
        panic!(
            "dux-web: could not clear the staging directory \"{}\": {err}",
            staged.display()
        );
    }
    copy_tree(dist, staged);
}

/// Recursive half of [`stage_dist`]; a copy failure panics, except a dangling
/// symlink, which has no bytes to embed.
fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to)
        .unwrap_or_else(|err| panic!("dux-web: could not create \"{}\": {err}", to.display()));
    let entries = std::fs::read_dir(from)
        .unwrap_or_else(|err| panic!("dux-web: could not read \"{}\": {err}", from.display()));
    for entry in entries {
        let entry = entry
            .unwrap_or_else(|err| panic!("dux-web: could not read \"{}\": {err}", from.display()));
        let path = entry.path();
        let dest = to.join(entry.file_name());
        if path.is_dir() {
            copy_tree(&path, &dest);
            continue;
        }
        // `is_dir` and `exists` follow the link, so what is left here is a
        // dangling symlink, the one skip this function allows.
        if std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_symlink()) && !path.exists() {
            println!(
                "cargo:warning=dux-web: skipping the dangling symlink \"{}\" while staging \
                 web/dist; it points at nothing, so there are no bytes to embed.",
                path.display()
            );
            continue;
        }
        let bytes = std::fs::read(&path)
            .unwrap_or_else(|err| panic!("dux-web: could not read \"{}\": {err}", path.display()));
        let compressible = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| COMPRESSIBLE.contains(&e));
        let out = if compressible {
            // The gzip magic-byte check handles a dist gzipped in place by an
            // older build: those bytes are inflated first, then Brotli'd.
            let raw = if bytes.starts_with(&[0x1f, 0x8b]) {
                use std::io::Read;

                use flate2::read::GzDecoder;

                let mut out = Vec::new();
                GzDecoder::new(&bytes[..])
                    .read_to_end(&mut out)
                    .unwrap_or_else(|err| {
                        panic!(
                            "dux-web: could not inflate the in-place-gzipped \"{}\": {err}",
                            path.display()
                        )
                    });
                out
            } else {
                bytes
            };
            let params = BrotliEncoderParams {
                quality: 11,
                ..Default::default()
            };
            let mut compressed = Vec::new();
            brotli::BrotliCompress(&mut raw.as_slice(), &mut compressed, &params).unwrap_or_else(
                |err| panic!("dux-web: could not brotli \"{}\": {err}", path.display()),
            );
            compressed
        } else {
            bytes
        };
        std::fs::write(&dest, out)
            .unwrap_or_else(|err| panic!("dux-web: could not write \"{}\": {err}", dest.display()));
    }
}

fn run(dir: &Path, cmd: &str, args: &[&str]) -> Option<()> {
    Command::new(cmd)
        .args(args)
        .current_dir(dir)
        .status()
        .ok()
        .filter(std::process::ExitStatus::success)
        .map(|_| ())
}
