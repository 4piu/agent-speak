//! Small shared primitives for private local descriptor files and tokens.

use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::Path,
};

#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

use serde::Serialize;
pub(crate) fn random_token() -> io::Result<String> {
    let mut bytes = [0_u8; 32];
    getrandom::fill(&mut bytes).map_err(io::Error::other)?;
    let mut token = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        write!(&mut token, "{byte:02x}").expect("writing to a String cannot fail");
    }
    Ok(token)
}

pub(crate) fn constant_time_equal(left: &str, right: &str) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.bytes()
        .zip(right.bytes())
        .fold(0_u8, |difference, (left, right)| {
            difference | (left ^ right)
        })
        == 0
}

/// Create `path` holding `value` as JSON, private to this user. A reader
/// sees no file or the whole file, never a partial one: the contents go to
/// a temporary file beside it, which is then linked into place. Linking
/// fails if `path` already exists, which then belongs to somebody else and
/// stays untouched.
pub(crate) fn write_private_json(path: &Path, value: &impl Serialize) -> io::Result<()> {
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(format!(".{}.tmp", std::process::id()));
    let temporary = std::path::PathBuf::from(temporary);
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(&temporary)?;
    let result = (|| {
        let bytes = serde_json::to_vec(value).map_err(io::Error::other)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        #[cfg(unix)]
        {
            let mode = file.metadata()?.permissions().mode() & 0o777;
            if mode != 0o600 {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "descriptor permissions are not private",
                ));
            }
        }
        drop(file);
        fs::hard_link(&temporary, path)
    })();
    let _ = fs::remove_file(&temporary);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_is_fixed_length_and_comparison_checks_every_equal_length_byte() {
        let token = random_token().unwrap();
        assert_eq!(token.len(), 64);
        assert!(constant_time_equal(&token, &token));
        // Change the first hex digit to a different one; a fixed "0" would
        // collide with the 1-in-16 tokens that already start with "0".
        let first = if token.starts_with('0') { '1' } else { '0' };
        assert!(!constant_time_equal(
            &token,
            &format!("{first}{}", &token[1..])
        ));
        // The last byte matters too, so the comparison cannot stop early.
        let last = if token.ends_with('0') { '1' } else { '0' };
        assert!(!constant_time_equal(
            &token,
            &format!("{}{last}", &token[..63])
        ));
        assert!(!constant_time_equal(&token, &token[..63]));
    }

    #[test]
    fn private_json_never_overwrites_an_existing_path() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("descriptor.json");
        std::fs::write(&path, b"owned elsewhere").unwrap();

        assert!(write_private_json(&path, &serde_json::json!({"secret": true})).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"owned elsewhere");
    }
}
