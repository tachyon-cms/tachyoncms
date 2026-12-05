//! The admin app's built files, embedded in the binary.
//!
//! Its own crate so a new admin build recompiles this and relinks, not the API.

use rust_embed::{Embed, EmbeddedFile};

// Only build.rs calls it; compiled here so its tests run.
#[cfg(test)]
mod require;

// A missing folder gives an empty `Files`, so a build without Node works.
#[derive(Embed, Debug)]
#[folder = "../../admin/build/"]
#[allow_missing = true]
struct Files;

/// A path is relative to the build folder, with no leading slash.
pub fn get(path: &str) -> Option<EmbeddedFile> {
    Files::get(path)
}

/// True when the admin has been built (its `index.html` is present).
pub fn built() -> bool {
    Files::get("index.html").is_some()
}
