//! Secrets on their way from the UI to the engine.

use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize, Serializer};

/// A password or passphrase typed by the user. `Debug` hides it, and it is wiped when dropped.
///
/// It is written as an empty string when serialised: no answer of the engine contains one, and a
/// request that is echoed or logged by mistake gives nothing away.
#[derive(Clone, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(from = "String")]
pub struct Secret(#[cfg_attr(feature = "ts", ts(type = "string"))] SecretString);

impl Secret {
    pub fn expose(&self) -> &str {
        self.0.expose_secret()
    }
    pub fn into_inner(self) -> SecretString {
        self.0
    }
}
impl From<String> for Secret {
    fn from(s: String) -> Self {
        Self(s.into())
    }
}
impl From<&str> for Secret {
    fn from(s: &str) -> Self {
        Self(s.into())
    }
}
impl PartialEq for Secret {
    fn eq(&self, other: &Self) -> bool {
        self.expose() == other.expose()
    }
}
impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(…)")
    }
}
impl Serialize for Secret {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str("")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_read_but_never_shown_or_written() {
        let s: Secret = serde_json::from_str("\"hunter2\"").unwrap();
        assert_eq!(s.expose(), "hunter2");
        assert!(!format!("{s:?}").contains("hunter2"));
        assert_eq!(serde_json::to_string(&s).unwrap(), "\"\"");
    }
}
