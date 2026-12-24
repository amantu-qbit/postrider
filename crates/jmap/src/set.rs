//! The answers to `/set` and `/import`, which say for each object what became of it.

use crate::errors::SetError;
use serde::Deserialize;
use serde::de::{DeserializeOwned, Deserializer, IgnoredAny};
use std::collections::HashMap;
use std::time::Duration;

/// Before each further try, if there is reason to believe that it will succeed.
pub(crate) const PAUSES: [Duration; 3] = [
    Duration::from_millis(50),
    Duration::from_millis(200),
    Duration::from_millis(800),
];

/// `T` describes an object that was created.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", bound = "T: DeserializeOwned")]
pub(crate) struct SetResult<T = IgnoredAny> {
    #[serde(default, deserialize_with = "map")]
    pub created: HashMap<String, T>,
    #[serde(default, deserialize_with = "map")]
    pub updated: HashMap<String, IgnoredAny>,
    #[serde(default, deserialize_with = "crate::wire::or_default")]
    pub destroyed: Vec<String>,
    #[serde(default, deserialize_with = "map")]
    pub not_created: HashMap<String, SetError>,
    #[serde(default, deserialize_with = "map")]
    pub not_updated: HashMap<String, SetError>,
    #[serde(default, deserialize_with = "map")]
    pub not_destroyed: HashMap<String, SetError>,
}

/// An object that was created, as far as everybody needs it.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Created {
    pub id: String,
}

impl<T> SetResult<T> {
    /// See [`SetError::may_pass`].
    pub fn may_pass(&self) -> bool {
        let refused = [&self.not_created, &self.not_updated, &self.not_destroyed];
        refused
            .into_iter()
            .flat_map(HashMap::values)
            .any(SetError::may_pass)
    }

    /// What became of the only object that was to be created.
    pub fn the_created(mut self, key: &str) -> Result<T, SetError> {
        match self.created.remove(key) {
            Some(created) => Ok(created),
            None => Err(self.not_created.remove(key).unwrap_or_default()),
        }
    }
}

/// `null` where nothing is to be told, and for an object about which there is nothing to tell.
fn map<'de, D: Deserializer<'de>, T: DeserializeOwned>(
    d: D,
) -> Result<HashMap<String, T>, D::Error> {
    Ok(Option::deserialize(d)?.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_servers_send() {
        let r: SetResult<Created> = serde_json::from_str(
            r#"{"accountId":"a","oldState":null,"newState":"2","created":{"k":{"id":"M1","blobId":"b"}},"updated":{"x":null,"y":{"a":1}},
                "destroyed":null,"notCreated":null,"notUpdated":{"z":{"type":"notFound"}}}"#,
        )
        .unwrap();
        assert_eq!((r.updated.len(), r.destroyed.len()), (2, 0));
        assert!(r.not_updated["z"].is("notFound"));
        assert_eq!(r.the_created("k").unwrap().id, "M1");
        let r: SetResult<Created> =
            serde_json::from_str(r#"{"notCreated":{"k":{"type":"overQuota"}}}"#).unwrap();
        assert!(r.the_created("k").unwrap_err().is("overQuota"));
        let r: SetResult<Created> = serde_json::from_str("{}").unwrap();
        assert_eq!(
            r.the_created("k").unwrap_err().kind,
            "",
            "not a word about it"
        );
    }
}
