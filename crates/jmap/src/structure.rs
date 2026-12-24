//! The parts of a message.
//!
//! JMAP offers its own division into text, HTML and attachments. We read the tree and let
//! [`classify`] divide it, as for every other protocol, so that a message looks the same whichever
//! way it came.

use crate::wire::lenient;
use pr_types::structure::{PartNode, classify};
use pr_types::{RemotePart, TransferEncoding};
use serde::Deserialize;
use serde_json::value::RawValue;
use std::collections::HashMap;

/// What to ask for about each part.
pub(crate) const PROPERTIES: [&str; 9] = [
    "partId",
    "blobId",
    "size",
    "name",
    "type",
    "charset",
    "disposition",
    "cid",
    "subParts",
];
/// What to ask for in addition where [`Structure::has_calendar`]. For all messages it would be
/// expensive: Stalwart takes seven times as long for it.
pub(crate) const CONTENT_TYPE: &str = "header:Content-Type";

/// Separates a blob id from a number. No JMAP id contains this character.
const REPEATED: char = '~';
/// A tree with more parts is not looked at. Of a normal one `classify` keeps a thousand.
const MAX_PARTS: usize = 5000;

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct Structure {
    #[serde(deserialize_with = "lenient")]
    part_id: Option<String>,
    #[serde(deserialize_with = "lenient")]
    blob_id: Option<String>,
    #[serde(deserialize_with = "lenient")]
    size: Option<u64>,
    #[serde(deserialize_with = "lenient")]
    name: Option<String>,
    #[serde(rename = "type", deserialize_with = "lenient")]
    mime: Option<String>,
    #[serde(deserialize_with = "lenient")]
    charset: Option<String>,
    #[serde(deserialize_with = "lenient")]
    disposition: Option<String>,
    #[serde(deserialize_with = "lenient")]
    cid: Option<String>,
    #[serde(rename = "header:Content-Type", deserialize_with = "lenient")]
    content_type: Option<String>,
    sub_parts: Option<Vec<Structure>>,
}

impl Structure {
    /// `None` for a tree that is too deep or too large to be that of a message. Reading stops at a
    /// depth of 128 values, so nothing that comes out of here can exhaust the stack.
    pub fn read(raw: &RawValue) -> Option<Self> {
        let objects = raw.get().bytes().filter(|b| *b == b'{').count();
        if objects > MAX_PARTS {
            return None;
        }
        serde_json::from_str(raw.get()).ok()
    }

    /// There is a calendar entry in it whose `method` is not known.
    pub fn has_calendar(&self) -> bool {
        let children = self.sub_parts.iter().flatten();
        self.mime() == "text/calendar" && self.content_type.is_none()
            || children.into_iter().any(Self::has_calendar)
    }

    /// The id under which the text of each part is found in `bodyValues`, by blob.
    pub fn part_ids(&self, found: &mut HashMap<String, String>) {
        if let (Some(part), Some(blob)) = (&self.part_id, &self.blob_id) {
            found.insert(part.clone(), blob.clone());
        }
        self.sub_parts
            .iter()
            .flatten()
            .for_each(|p| p.part_ids(found));
    }

    pub fn parts(&self) -> Vec<RemotePart> {
        let mut blobs = HashMap::new();
        if self.is_multipart() {
            self.blobs("", &mut blobs);
        } else {
            blobs.insert("1".to_owned(), self.blob_id.as_deref());
        }
        let mut seen: HashMap<&str, usize> = HashMap::new();
        let mut parts = classify(&self.node());
        for part in &mut parts {
            let blob = blobs.get(&part.id).copied().flatten().unwrap_or_default();
            // Where the id is made from the content, two equal parts have the same.
            let times = seen.entry(blob).or_default();
            *times = times.saturating_add(1);
            part.id = if *times == 1 {
                blob.to_owned()
            } else {
                format!("{blob}{REPEATED}{times}")
            };
        }
        parts
    }

    /// What is not a media type at all counts as text (RFC 2045, 5.2).
    fn mime(&self) -> String {
        let is_type = |m: &&str| {
            m.split_once('/')
                .is_some_and(|(a, b)| !a.is_empty() && !b.is_empty())
        };
        self.mime
            .as_deref()
            .map(str::trim)
            .filter(is_type)
            .unwrap_or("text/plain")
            .to_ascii_lowercase()
    }

    fn is_multipart(&self) -> bool {
        self.mime().starts_with("multipart/")
    }

    fn node(&self) -> PartNode {
        let trimmed = |s: &Option<String>| {
            s.as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        PartNode {
            mime: self.mime(),
            charset: trimmed(&self.charset),
            // Blobs are decoded, and the sizes are those of the decoded data.
            encoding: TransferEncoding::Identity,
            name: trimmed(&self.name),
            size: self.size.unwrap_or(0),
            content_id: trimmed(&self.cid)
                .map(|c| c.trim_start_matches('<').trim_end_matches('>').to_owned()),
            disposition: trimmed(&self.disposition).map(|d| d.to_ascii_lowercase()),
            calendar_method: self.content_type.as_deref().and_then(method),
            children: self.sub_parts.iter().flatten().map(Self::node).collect(),
        }
    }

    /// Numbers the parts as [`classify`] does.
    fn blobs<'a>(&'a self, prefix: &str, found: &mut HashMap<String, Option<&'a str>>) {
        for (n, part) in self.sub_parts.iter().flatten().enumerate() {
            let n = n.saturating_add(1);
            let section = if prefix.is_empty() {
                n.to_string()
            } else {
                format!("{prefix}.{n}")
            };
            if part.is_multipart() {
                part.blobs(&section, found);
            } else {
                found.insert(section, part.blob_id.as_deref());
            }
        }
    }
}

/// The blob behind the id of a part.
pub(crate) fn blob_of(part: &str) -> &str {
    part.split(REPEATED).next().unwrap_or_default()
}

/// The `method` parameter of a `Content-Type` field.
fn method(content_type: &str) -> Option<String> {
    let mut quoted = false;
    let parameters = content_type.split(|c| {
        quoted ^= c == '"';
        c == ';' && !quoted
    });
    parameters.skip(1).find_map(|p| {
        let (name, value) = p.split_once('=')?;
        let value = value.trim().trim_matches('"').trim();
        (name.trim().eq_ignore_ascii_case("method") && !value.is_empty()).then(|| value.to_owned())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pr_types::PartRole;

    fn read(json: &str) -> Option<Structure> {
        Structure::read(&RawValue::from_string(json.to_owned()).unwrap())
    }

    #[test]
    fn parts_are_addressed_by_blob() {
        let s = read(
            r#"{"type":"multipart/mixed","blobId":null,"partId":null,"subParts":[
                {"type":"multipart/Alternative","subParts":[
                    {"partId":"2","blobId":"b2","type":"text/plain","charset":"utf-8","size":10},
                    {"partId":"3","blobId":"b3","type":"TEXT/HTML","charset":"utf-8","size":20,"name":null}]},
                {"partId":"4","blobId":"same","type":"image/png","size":5,"cid":"<a@b>","disposition":"Attachment","name":"x.png"},
                {"partId":"5","blobId":"same","type":"image/png","size":5,"disposition":"attachment"},
                {"partId":"6","blobId":null,"type":null}]}"#,
        )
        .unwrap();
        let parts = s.parts();
        let seen: Vec<_> = parts
            .iter()
            .map(|p| (p.id.as_str(), p.mime.as_str(), p.role, p.size))
            .collect();
        assert_eq!(
            seen,
            [
                ("b2", "text/plain", PartRole::Body, 10),
                ("b3", "text/html", PartRole::Body, 20),
                ("same", "image/png", PartRole::Attachment, 5),
                ("same~2", "image/png", PartRole::Attachment, 5),
                ("", "text/plain", PartRole::Body, 0),
            ]
        );
        assert_eq!(parts[2].content_id.as_deref(), Some("a@b"));
        assert_eq!((blob_of("same~2"), blob_of("same")), ("same", "same"));
        let mut ids = HashMap::new();
        s.part_ids(&mut ids);
        assert_eq!(ids.len(), 4);
        assert_eq!(ids["3"], "b3");
    }

    #[test]
    fn a_message_of_one_part() {
        let parts = read(r#"{"partId":"0","blobId":"b","type":"text/plain","size":3}"#)
            .unwrap()
            .parts();
        assert_eq!((parts.len(), parts[0].id.as_str()), (1, "b"));
        assert!(parts[0].in_text && parts[0].in_html);
    }

    #[test]
    fn invitations() {
        let json = |extra: &str| {
            format!(
                r#"{{"type":"multipart/alternative","subParts":[{{"blobId":"t","type":"text/plain"}},
                    {{"blobId":"c","type":"text/calendar"{extra}}}]}}"#
            )
        };
        let without = read(&json("")).unwrap();
        assert!(without.has_calendar());
        assert_eq!(without.parts()[1].role, PartRole::Attachment);
        let with = read(&json(
            r#","header:Content-Type":" text/calendar; charset=\"a;b\";\r\n METHOD=\"REQUEST\"""#,
        ))
        .unwrap();
        assert!(!with.has_calendar(), "asked once is enough");
        assert_eq!(with.parts()[1].role, PartRole::Calendar);
        assert_eq!(method("text/calendar; x=\"; method=NO\""), None);
        assert_eq!(
            method("text/calendar;method = reply ;x=y").as_deref(),
            Some("reply")
        );
        assert_eq!(method("text/calendar; method="), None);
    }

    #[test]
    fn trees_that_are_attacks() {
        let deep = |n: usize| {
            format!(
                r#"{}{{"blobId":"b","type":"text/plain"}}{}"#,
                r#"{"type":"multipart/mixed","subParts":["#.repeat(n),
                "]}".repeat(n)
            )
        };
        assert_eq!(read(&deep(20)).unwrap().parts().len(), 1);
        // Deeper than `classify` goes, and deeper than the JSON parser does.
        assert!(read(&deep(50)).unwrap().parts().is_empty());
        assert_eq!(read(&deep(2000)), None);
        let wide = format!(
            r#"{{"type":"multipart/mixed","subParts":[{}{{}}]}}"#,
            r#"{"blobId":"b"},"#.repeat(3000)
        );
        assert_eq!(read(&wide).unwrap().parts().len(), 1000);
        let wider = format!(
            r#"{{"type":"multipart/mixed","subParts":[{}{{}}]}}"#,
            "{},".repeat(5000)
        );
        assert_eq!(read(&wider), None);
        assert_eq!(read("7"), None);
    }
}
