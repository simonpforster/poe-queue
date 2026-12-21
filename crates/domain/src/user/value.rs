use uuid::Uuid;

use super::error::UserError;
use crate::name::{clean_name, is_invisible};

pub const MAX_DISPLAY_NAME_LEN: usize = 32;
/// The longest address SMTP can deliver to, in bytes.
pub const MAX_EMAIL_LEN: usize = 254;

/// Emails are stored and looked up trimmed and lowercased, so one address
/// can't hold two accounts and logging in doesn't depend on case.
pub fn normalize_email(email: &str) -> String {
    email.trim().to_lowercase()
}

/// A normalised email for a new account. Only its shape is checked.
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

pub fn parse_display_name(name: &str) -> Result<String, UserError> {
    let name = clean_name(name);
    if name.is_empty() || name.chars().count() > MAX_DISPLAY_NAME_LEN {
        return Err(UserError::InvalidDisplayName);
    }
    Ok(name)
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct UserId(Uuid);

impl UserId {
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }

    pub fn from_uuid(id: Uuid) -> Self {
        Self(id)
    }

    pub fn as_uuid(&self) -> &Uuid {
        &self.0
    }
}

impl Default for UserId {
    fn default() -> Self {
        Self::new()
    }
}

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
