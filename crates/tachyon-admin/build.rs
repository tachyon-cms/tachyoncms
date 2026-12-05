use std::path::Path;

#[path = "src/require.rs"]
mod require;

fn main() {
    // Cargo scans a directory recursively, so new hashed file names rebuild too.
    println!("cargo:rerun-if-changed=../../admin/build");
    println!("cargo:rerun-if-env-changed=TACHYON_REQUIRE_ADMIN");
    let required = std::env::var("TACHYON_REQUIRE_ADMIN").ok();
    if let Err(msg) = require::require_admin(Path::new("../../admin/build"), required.as_deref()) {
        panic!("{msg}");
    }
}
