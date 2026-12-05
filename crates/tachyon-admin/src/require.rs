use std::path::Path;

/// Fails when a release build asks for the admin and it has not been built.
///
/// Shared with `build.rs`, which includes this file by path.
pub fn require_admin(build_dir: &Path, required: Option<&str>) -> Result<(), String> {
    if required == Some("1") && !build_dir.join("index.html").is_file() {
        return Err(
            "TACHYON_REQUIRE_ADMIN is set but admin/build has no index.html; \
             run npm --prefix admin ci && npm --prefix admin run build first"
                .into(),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::require_admin;

    #[test]
    fn required_and_missing_fails_with_the_command() {
        let dir = tempfile::tempdir().unwrap();
        let err = require_admin(dir.path(), Some("1")).unwrap_err();
        assert_eq!(
            err,
            "TACHYON_REQUIRE_ADMIN is set but admin/build has no index.html; run npm --prefix admin ci && npm --prefix admin run build first"
        );
    }

    #[test]
    fn not_required_or_present_passes() {
        let dir = tempfile::tempdir().unwrap();
        assert!(require_admin(dir.path(), None).is_ok());
        assert!(require_admin(dir.path(), Some("0")).is_ok());
        std::fs::write(dir.path().join("index.html"), "x").unwrap();
        assert!(require_admin(dir.path(), Some("1")).is_ok());
    }
}
