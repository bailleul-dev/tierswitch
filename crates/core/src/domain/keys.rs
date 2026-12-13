//! A provider's API keys: several per provider, each known by
//! the start of its SHA-256 and shown by its last characters only.

use jiff::Timestamp;
use sha2::{Digest, Sha256};

/// A key, never shown: its `Debug` hides it, and it is not serialized.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    /// The key as given, trimmed; `None` when empty or `anonymous` (the
    /// word tiersurf stores for providers that need no key).
    pub fn new(raw: &str) -> Option<Self> {
        let raw = raw.trim();
        (!raw.is_empty() && raw != "anonymous" && !raw.contains(char::is_whitespace))
            .then(|| Self(raw.to_owned()))
    }

    /// The key, to send it to its provider and nowhere else.
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// Its identifier: the first 6 bytes of its SHA-256, in hexadecimal,
    /// as tiersurf names it.
    pub fn id(&self) -> KeyId {
        let digest = Sha256::digest(self.0.as_bytes());
        KeyId(digest[..6].iter().map(|b| format!("{b:02x}")).collect())
    }

    /// What can be shown of it: its last four characters.
    pub fn hint(&self) -> String {
        let chars: Vec<char> = self.0.chars().collect();
        if chars.len() < 12 {
            return "…".to_owned();
        }
        let last: String = chars[chars.len() - 4..].iter().collect();
        format!("…{last}")
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

/// A key's identifier: 12 hexadecimal characters.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct KeyId(String);

impl KeyId {
    /// Reads an identifier, as the API and the store give it back.
    pub fn parse(raw: &str) -> Option<Self> {
        let raw = raw.trim();
        (raw.len() == 12 && raw.chars().all(|c| c.is_ascii_hexdigit()))
            .then(|| Self(raw.to_ascii_lowercase()))
    }

    /// Its text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for KeyId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// One key of one provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderKey {
    /// The provider it opens.
    pub provider: String,
    /// The key.
    pub secret: Secret,
    /// When it was added.
    pub added_at: Timestamp,
}

impl ProviderKey {
    /// `raw` as a key of `provider`, added at `added_at`; `None` when it is
    /// empty.
    pub fn new(provider: &str, raw: &str, added_at: Timestamp) -> Option<Self> {
        Some(Self {
            provider: provider.to_owned(),
            secret: Secret::new(raw)?,
            added_at,
        })
    }

    /// Its identifier.
    pub fn id(&self) -> KeyId {
        self.secret.id()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_is_known_by_its_hash_and_shown_by_its_end() {
        let secret = Secret::new("  gsk_0123456789abcdefWXYZ\n").expect("a key");
        assert_eq!(secret.expose(), "gsk_0123456789abcdefWXYZ");
        assert_eq!(secret.id().as_str().len(), 12);
        assert_eq!(
            secret.id(),
            Secret::new("gsk_0123456789abcdefWXYZ").expect("a key").id()
        );
        assert_eq!(secret.hint(), "…WXYZ");
        assert_eq!(Secret::new("short").expect("a key").hint(), "…");
        assert!(!format!("{secret:?}").contains("gsk_"));
        assert_eq!(KeyId::parse(secret.id().as_str()), Some(secret.id()));
        assert_eq!(KeyId::parse("not-an-id"), None);
    }

    #[test]
    fn no_key_is_made_of_nothing() {
        assert_eq!(Secret::new("  "), None);
        assert_eq!(Secret::new("anonymous"), None);
        assert_eq!(Secret::new("two words"), None);
    }

    #[test]
    fn its_id_is_tiersurfs() {
        // tiersurf's key_id: the first 6 bytes of SHA-256, in hexadecimal.
        assert_eq!(
            Secret::new("abc").expect("a key").id().as_str(),
            "ba7816bf8f01"
        );
    }
}
