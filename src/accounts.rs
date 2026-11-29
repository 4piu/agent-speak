//! Admin passwords and the names people give accounts and tokens.

use argon2::{
    Argon2,
    password_hash::{PasswordHasher, PasswordVerifier, phc::PasswordHash},
};
use thiserror::Error;

/// Passwords shorter than this are refused. NIST SP 800-63B accepts 8 for
/// user-chosen passwords; this is a server reachable over the network, so the
/// bar is higher.
pub const MINIMUM_PASSWORD_CHARACTERS: usize = 8;
/// Long enough for any passphrase, short enough to bound hashing work.
pub const MAXIMUM_PASSWORD_BYTES: usize = 1024;
pub const MAXIMUM_NAME_CHARACTERS: usize = 64;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum AccountError {
    #[error("the password needs at least {MINIMUM_PASSWORD_CHARACTERS} characters")]
    PasswordTooShort,
    #[error("the password is longer than {MAXIMUM_PASSWORD_BYTES} bytes")]
    PasswordTooLong,
    #[error("the passwords don't match")]
    PasswordMismatch,
    #[error(
        "`{0}` isn't a valid name: use 1 to {MAXIMUM_NAME_CHARACTERS} letters, digits, `.`, `_` or `-`"
    )]
    Name(String),
    #[error("password hashing failed: {0}")]
    Hash(String),
}

pub fn validate_password(password: &str) -> Result<(), AccountError> {
    if password.len() > MAXIMUM_PASSWORD_BYTES {
        return Err(AccountError::PasswordTooLong);
    }
    if password.chars().count() < MINIMUM_PASSWORD_CHARACTERS {
        return Err(AccountError::PasswordTooShort);
    }
    Ok(())
}

/// Argon2id with the crate defaults (19 MiB, 2 passes, 1 lane), which match
/// the OWASP recommendation, and a random salt. Returns a PHC string.
pub fn hash_password(password: &str) -> Result<String, AccountError> {
    validate_password(password)?;
    Argon2::default()
        .hash_password(password.as_bytes())
        .map(|hash| hash.to_string())
        .map_err(|error| AccountError::Hash(error.to_string()))
}

/// Constant-time verification; parameters come from the stored hash, so
/// older hashes keep working if the defaults change.
pub fn verify_password(password: &str, stored: &str) -> bool {
    if password.len() > MAXIMUM_PASSWORD_BYTES {
        return false;
    }
    let Ok(parsed) = PasswordHash::new(stored) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

/// Names of accounts and agent tokens: short, unambiguous in logs and URLs.
pub fn validate_name(name: &str) -> Result<(), AccountError> {
    let valid = !name.is_empty()
        && name.chars().count() <= MAXIMUM_NAME_CHARACTERS
        && name
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "._-".contains(character));
    if valid {
        Ok(())
    } else {
        Err(AccountError::Name(name.chars().take(80).collect()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_are_argon2id_salted_and_verify() {
        let first = hash_password("correct horse battery").unwrap();
        let second = hash_password("correct horse battery").unwrap();
        assert!(first.starts_with("$argon2id$v=19$"));
        assert_ne!(first, second, "each hash has its own salt");
        assert!(verify_password("correct horse battery", &first));
        assert!(!verify_password("correct horse batterx", &first));
        assert!(!verify_password("correct horse battery", "not a hash"));
    }

    #[test]
    fn passwords_have_a_length_floor_and_ceiling() {
        assert_eq!(
            hash_password("seven77").unwrap_err(),
            AccountError::PasswordTooShort
        );
        assert!(validate_password("eight888").is_ok());
        assert_eq!(
            validate_password(&"x".repeat(MAXIMUM_PASSWORD_BYTES + 1)),
            Err(AccountError::PasswordTooLong)
        );
        // Characters, not bytes, count toward the floor.
        assert!(validate_password("ääääääääääää").is_ok());
    }

    #[test]
    fn names_are_short_and_plain() {
        for good in ["admin", "laptop-claude", "build.host_2"] {
            assert!(validate_name(good).is_ok(), "{good}");
        }
        for bad in ["", "has space", "slash/name", "émile", &"x".repeat(65)] {
            assert!(validate_name(bad).is_err(), "{bad}");
        }
    }
}
