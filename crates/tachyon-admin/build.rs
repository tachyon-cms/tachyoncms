use std::path::Path;

#[path = "src/require.rs"]
mod require;

fn main() {
    // Cargo scans a directory recursively, so new hashed file names rebuild too.
    // A path that doesn't exist reruns this script every build, so a build
    // without Node watches admin/ (it sees build/ appear) or, failing that, us.
    let watch = ["../../admin/build", "../../admin", "build.rs"]
        .into_iter()
        .find(|p| Path::new(p).exists())
        .unwrap();
    println!("cargo:rerun-if-changed={watch}");
    println!("cargo:rerun-if-env-changed=TACHYON_REQUIRE_ADMIN");
    let required = std::env::var("TACHYON_REQUIRE_ADMIN").ok();
    let release = std::env::var("PROFILE").is_ok_and(|p| p == "release");
    if let Err(msg) =
        require::require_admin(Path::new("../../admin/build"), required.as_deref(), release)
    {
        panic!("{msg}");
    }
}
