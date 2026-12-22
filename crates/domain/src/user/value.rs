use crate::id::uuid_id;

use super::error::UserError;
use crate::name::{clean_name, is_invisible};

pub const MAX_DISPLAY_NAME_LEN: usize = 32;
/// The longest address SMTP can deliver to, in bytes.
pub const MIN_PASSWORD_LEN: usize = 8;
/// Keeps hashing time and request size bounded.
pub const MAX_PASSWORD_LEN: usize = 256;
pub const MAX_EMAIL_LEN: usize = 254;

/// Emails are stored and looked up trimmed and lowercased, so one address
/// can't hold two accounts and logging in doesn't depend on case.
#[must_use]
pub fn normalize_email(email: &str) -> String {
    email.trim().to_lowercase()
}

/// A normalised email for a new account. Only its shape is checked.
/// # Errors
///
/// Returns [`UserError::InvalidEmail`] when it lacks a local part or a single
/// `@` domain, is too long, or has invisible characters.
pub fn parse_email(email: &str) -> Result<String, UserError> {
    let email = normalize_email(email);
    let (local, domain) = email.split_once('@').ok_or(UserError::InvalidEmail)?;
    let valid = email.len() <= MAX_EMAIL_LEN
        && !local.is_empty()
        && !domain.is_empty()
        && !domain.contains('@')
        && !email.chars().any(is_invisible);
    if valid {
        Ok(email)
    } else {
        Err(UserError::InvalidEmail)
    }
}

/// Lengths count characters, not bytes.
///
/// # Errors
///
/// Returns [`UserError::WeakPassword`] when the length is out of range.
pub fn parse_password(password: &str) -> Result<&str, UserError> {
    if (MIN_PASSWORD_LEN..=MAX_PASSWORD_LEN).contains(&password.chars().count()) {
        Ok(password)
    } else {
        Err(UserError::WeakPassword)
    }
}

/// # Errors
///
/// Returns [`UserError::InvalidDisplayName`] when the cleaned name is empty or too long.
pub fn parse_display_name(name: &str) -> Result<String, UserError> {
    let name = clean_name(name);
    if name.is_empty() || name.chars().count() > MAX_DISPLAY_NAME_LEN {
        return Err(UserError::InvalidDisplayName);
    }
    Ok(name)
}

uuid_id!(UserId);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emails_are_normalised() {
        assert_eq!(
            parse_email("  Alice+poe@Example.Test ").unwrap(),
            "alice+poe@example.test"
        );
    }

    #[test]
    fn passwords_count_characters() {
        // 7 characters, 14 bytes.
        assert!(parse_password("пароль1").is_err());
        assert!(parse_password("пароль12").is_ok());
        assert!(parse_password(&"a".repeat(MAX_PASSWORD_LEN)).is_ok());
        assert!(parse_password(&"a".repeat(MAX_PASSWORD_LEN + 1)).is_err());
    }

    #[test]
    fn malformed_emails_are_refused() {
        for bad in [
            "",
            "alice",
            "@example.test",
            "alice@",
            "@@@",
            "a@b@c",
            "a b@example.test",
            "a b\n@\0",
            "a\u{200b}@example.test",
        ] {
            assert!(parse_email(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn emails_may_have_254_bytes() {
        let longest = format!("{}@x.test", "a".repeat(MAX_EMAIL_LEN - 7));
        assert!(parse_email(&longest).is_ok());
        assert!(parse_email(&format!("a{longest}")).is_err());
    }

    #[test]
    fn display_names_count_characters() {
        assert!(parse_display_name(&"神".repeat(32)).is_ok());
        assert!(parse_display_name(&"神".repeat(33)).is_err());
        assert!(parse_display_name("\u{200b}").is_err());
        assert_eq!(parse_display_name(" Alice ").unwrap(), "Alice");
    }
}
