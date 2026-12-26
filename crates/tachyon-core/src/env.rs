//! Settings that can come from the environment or from a file.

use std::{env::VarError, io, path::Path};

/// `NAME` gives the value directly; `NAME_FILE` names a file holding it
/// (one trailing newline dropped). Setting both is an error.
pub fn env_value(name: &str) -> Result<Option<String>, String> {
    env_value_with(name, |k| std::env::var(k), |p| std::fs::read_to_string(p))
}

/// The testable core of `env_value`: `var` looks up a variable like
/// `std::env::var`, `read` reads a file. A value that isn't UTF-8 counts as set,
/// but is an error.
pub fn env_value_with(
    name: &str,
    var: impl Fn(&str) -> Result<String, VarError>,
    read: impl Fn(&Path) -> io::Result<String>,
) -> Result<Option<String>, String> {
    let file_name = format!("{name}_FILE");
    let look = |k: &str| match var(k) {
        Ok(v) => Ok(Some(v)),
        Err(VarError::NotPresent) => Ok(None),
        Err(VarError::NotUnicode(_)) => Err(format!("{k} isn't valid UTF-8")),
    };
    match (look(name)?, look(&file_name)?) {
        (None, None) => Ok(None),
        (Some(v), None) => Ok(Some(v)),
        (Some(_), Some(_)) => Err(format!("set {name} or {file_name}, not both")),
        (None, Some(path)) => {
            let mut text = read(Path::new(&path)).map_err(|e| {
                // The kind only: an OS error can quote more than we want logged.
                format!(
                    "{file_name} names {path}, which can't be read: {}",
                    e.kind()
                )
            })?;
            if text.ends_with("\r\n") {
                text.truncate(text.len() - 2);
            } else if text.ends_with('\n') {
                text.truncate(text.len() - 1);
            }
            if text.is_empty() {
                return Err(format!("{file_name} names {path}, which is empty"));
            }
            Ok(Some(text))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Result<String, VarError> + 'a {
        move |k| {
            pairs
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| v.to_string())
                .ok_or(VarError::NotPresent)
        }
    }

    fn real_read(p: &Path) -> io::Result<String> {
        std::fs::read_to_string(p)
    }

    fn from_file(contents: &str) -> Result<Option<String>, String> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secret");
        std::fs::write(&path, contents).unwrap();
        let p = path.to_str().unwrap().to_string();
        env_value_with("TACHYON_X", vars(&[("TACHYON_X_FILE", &p)]), real_read)
    }

    #[test]
    fn a_plain_variable_wins_when_alone() {
        let got = env_value_with("TACHYON_X", vars(&[("TACHYON_X", "abc")]), real_read);
        assert_eq!(got, Ok(Some("abc".into())));
        assert_eq!(env_value_with("TACHYON_X", vars(&[]), real_read), Ok(None));
    }

    #[test]
    fn a_file_variable_is_read() {
        assert_eq!(from_file("hunter2"), Ok(Some("hunter2".into())));
    }

    #[test]
    fn file_values_trim_one_newline_and_keep_spaces() {
        assert_eq!(from_file("pw \n"), Ok(Some("pw ".into())));
        assert_eq!(from_file("pw\r\n"), Ok(Some("pw".into())));
        assert_eq!(from_file("pw\n\n"), Ok(Some("pw\n".into())));
        assert_eq!(from_file("pw"), Ok(Some("pw".into())));
    }

    #[test]
    fn both_set_is_an_error_naming_both() {
        let got = env_value_with(
            "TACHYON_X",
            vars(&[("TACHYON_X", "a"), ("TACHYON_X_FILE", "/f")]),
            real_read,
        );
        assert_eq!(got, Err("set TACHYON_X or TACHYON_X_FILE, not both".into()));
    }

    #[test]
    fn an_unreadable_file_names_the_path_not_the_contents() {
        let err = env_value_with(
            "TACHYON_X",
            vars(&[("TACHYON_X_FILE", "/run/secrets/x")]),
            |_| Err(io::Error::new(io::ErrorKind::PermissionDenied, "hunter2")),
        )
        .unwrap_err();
        assert_eq!(
            err,
            "TACHYON_X_FILE names /run/secrets/x, which can't be read: permission denied"
        );
        assert!(!err.contains("hunter2"));
    }

    #[test]
    fn a_directory_is_unreadable() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().to_str().unwrap().to_string();
        let err =
            env_value_with("TACHYON_X", vars(&[("TACHYON_X_FILE", &p)]), real_read).unwrap_err();
        assert!(err.starts_with(&format!("TACHYON_X_FILE names {p}, which can't be read: ")));
    }

    #[test]
    fn an_empty_file_is_an_error() {
        for body in ["", "\n", "\r\n"] {
            let err = from_file(body).unwrap_err();
            assert!(err.ends_with(", which is empty"), "{err}");
        }
    }

    #[test]
    fn a_missing_file_names_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("nope").to_str().unwrap().to_string();
        let err =
            env_value_with("TACHYON_X", vars(&[("TACHYON_X_FILE", &p)]), real_read).unwrap_err();
        assert_eq!(
            err,
            format!("TACHYON_X_FILE names {p}, which can't be read: entity not found")
        );
    }

    #[test]
    fn a_non_utf8_value_is_an_error_not_unset() {
        use std::ffi::OsString;
        let bad = |k: &str| match k {
            "TACHYON_X" => Err(VarError::NotUnicode(OsString::from("secret"))),
            "TACHYON_X_FILE" => Ok("/f".to_string()),
            _ => Err(VarError::NotPresent),
        };
        let err = env_value_with("TACHYON_X", bad, real_read).unwrap_err();
        assert_eq!(err, "TACHYON_X isn't valid UTF-8");
        let bad_file = |k: &str| match k {
            "TACHYON_X_FILE" => Err(VarError::NotUnicode(OsString::from("secret"))),
            _ => Err(VarError::NotPresent),
        };
        let err = env_value_with("TACHYON_X", bad_file, real_read).unwrap_err();
        assert_eq!(err, "TACHYON_X_FILE isn't valid UTF-8");
    }
}
