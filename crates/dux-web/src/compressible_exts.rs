// Asset extensions the embed stores Brotli-compressed: `build.rs` compresses by
// this list while staging `web/dist`, and `web_assets.rs` serves them with `Content-Encoding: br`.

/// Text asset extensions worth compressing. Binary assets (fonts, images,
/// wasm) are already compressed, so they're left raw.
pub const COMPRESSIBLE: &[&str] = &[
    "js",
    "css",
    "html",
    "json",
    "svg",
    "webmanifest",
    "txt",
    "map",
];

/// Whether a path names an asset the embed stores Brotli-compressed, decided by
/// its extension; Brotli has no magic bytes, so the extension is the whole contract.
pub fn compressible_path(path: &str) -> bool {
    std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| COMPRESSIBLE.contains(&e))
}
