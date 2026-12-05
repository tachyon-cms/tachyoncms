use std::path::Path;

/// What `npm run build:e2e` leaves in admin/build: that build carries a test handle on
/// the API client, so it must never ship.
pub const E2E_MARKER: &str = ".e2e-build";

/// Fails when a release build asks for the admin and it has not been built, or when a
/// release build (or one that requires the admin) would embed the e2e build.
///
/// Shared with `build.rs`, which includes this file by path.
pub fn require_admin(
    build_dir: &Path,
    required: Option<&str>,
    release: bool,
) -> Result<(), String> {
    let required = required == Some("1");
    if required && !build_dir.join("index.html").is_file() {
        return Err(
            "TACHYON_REQUIRE_ADMIN is set but admin/build has no index.html; \
             run npm --prefix admin ci && npm --prefix admin run build first"
                .into(),
        );
    }
    if (required || release) && build_dir.join(E2E_MARKER).exists() {
        return Err(
            "admin/build is the e2e build (npm run build:e2e), which must not ship; \
             run npm --prefix admin run build first"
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
        let err = require_admin(dir.path(), Some("1"), false).unwrap_err();
        assert_eq!(
            err,
            "TACHYON_REQUIRE_ADMIN is set but admin/build has no index.html; run npm --prefix admin ci && npm --prefix admin run build first"
        );
    }

    #[test]
    fn not_required_or_present_passes() {
        let dir = tempfile::tempdir().unwrap();
        assert!(require_admin(dir.path(), None, false).is_ok());
        assert!(require_admin(dir.path(), Some("0"), false).is_ok());
        std::fs::write(dir.path().join("index.html"), "x").unwrap();
        assert!(require_admin(dir.path(), Some("1"), false).is_ok());
        assert!(require_admin(dir.path(), None, true).is_ok());
    }

    #[test]
    fn the_e2e_build_is_refused_for_release_or_when_required() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("index.html"), "x").unwrap();
        std::fs::write(dir.path().join(super::E2E_MARKER), "").unwrap();
        let message = "admin/build is the e2e build (npm run build:e2e), which must not ship; run npm --prefix admin run build first";
        assert_eq!(
            require_admin(dir.path(), Some("1"), false).unwrap_err(),
            message
        );
        assert_eq!(require_admin(dir.path(), None, true).unwrap_err(), message);
        // A debug build may serve it: that's how the e2e suite runs.
        assert!(require_admin(dir.path(), None, false).is_ok());
    }
}
