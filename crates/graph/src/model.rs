//! The objects of the service, as far as we use them.
//!
//! Reading is lenient: a property of an unexpected type counts as missing, so that one odd message
//! cannot keep a whole page of others away. The documents do not always agree on types either;
//! `concepts/delta-query-messages.md` shows `isRead` as a string.

use crate::json_text::mend;
use pr_types::Address;
use serde::de::{DeserializeOwned, Deserializer};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::value::RawValue;

/// Any property that is not what we expect counts as missing.
pub(crate) fn lenient<'de, D: Deserializer<'de>, T: DeserializeOwned + Default>(
    d: D,
) -> Result<T, D::Error> {
    let raw = <&RawValue>::deserialize(d)?.get();
    let mended = || {
        raw.contains("\\u")
            .then(|| serde_json::from_str(&mend(raw)).ok())
            .flatten()
    };
    Ok(serde_json::from_str(raw)
        .ok()
        .or_else(mended)
        .unwrap_or_default())
}

/// A list without the elements that cannot be read.
pub(crate) fn readable<'de, D: Deserializer<'de>, T: DeserializeOwned>(
    d: D,
) -> Result<Vec<T>, D::Error> {
    let raw = <&RawValue>::deserialize(d)?;
    let list: Vec<&RawValue> = serde_json::from_str(raw.get()).unwrap_or_default();
    Ok(list
        .into_iter()
        .filter_map(|e| serde_json::from_str(e.get()).ok())
        .collect())
}

fn truth<'de, D: Deserializer<'de>>(d: D) -> Result<Option<bool>, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::Bool(b) => Some(b),
        Value::String(s) if s.eq_ignore_ascii_case("true") => Some(true),
        Value::String(s) if s.eq_ignore_ascii_case("false") => Some(false),
        _ => None,
    })
}

/// One page of a list.
#[derive(Debug, Deserialize)]
pub(crate) struct Page<T: DeserializeOwned> {
    #[serde(default, deserialize_with = "list")]
    pub value: List<T>,
    #[serde(rename = "@odata.nextLink")]
    pub next: Option<String>,
    #[serde(rename = "@odata.deltaLink")]
    pub delta: Option<String>,
}

/// The elements of a page that can be read.
#[derive(Debug)]
pub(crate) struct List<T> {
    pub items: Vec<T>,
    /// There was a list, and nothing in it that cannot be read. Only then does it say what is *not*
    /// there.
    pub whole: bool,
}

impl<T> Default for List<T> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            whole: false,
        }
    }
}

fn list<'de, D: Deserializer<'de>, T: DeserializeOwned>(d: D) -> Result<List<T>, D::Error> {
    let raw = <&RawValue>::deserialize(d)?;
    let Ok(all) = serde_json::from_str::<Vec<&RawValue>>(raw.get()) else {
        return Ok(List::default());
    };
    let n = all.len();
    let items: Vec<T> = all
        .into_iter()
        .filter_map(|e| serde_json::from_str(e.get()).ok())
        .collect();
    Ok(List {
        whole: items.len() == n,
        items,
    })
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct Folder {
    #[serde(deserialize_with = "lenient")]
    pub id: String,
    #[serde(deserialize_with = "lenient")]
    pub display_name: String,
    #[serde(deserialize_with = "lenient")]
    pub parent_folder_id: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub child_folder_count: u64,
    #[serde(deserialize_with = "lenient")]
    pub total_item_count: Option<u32>,
    #[serde(deserialize_with = "lenient")]
    pub unread_item_count: Option<u32>,
    #[serde(deserialize_with = "truth")]
    pub is_hidden: Option<bool>,
    #[serde(rename = "@odata.type", deserialize_with = "lenient")]
    pub kind: Option<String>,
    #[serde(deserialize_with = "readable")]
    pub single_value_extended_properties: Vec<Extended>,
}

/// A MAPI property (`api-reference/v1.0/resources/singlevaluelegacyextendedproperty.md`).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Extended {
    #[serde(deserialize_with = "lenient")]
    pub id: String,
    #[serde(deserialize_with = "lenient")]
    pub value: Option<String>,
}

/// The value of a property, whose id is compared as Exchange does: `0x0E08` and `0xe08` are one.
pub(crate) fn extended<'a>(list: &'a [Extended], id: &str) -> Option<&'a str> {
    list.iter()
        .find(|e| same_property(&e.id, id))
        .and_then(|e| e.value.as_deref())
}

fn same_property(a: &str, b: &str) -> bool {
    let tag = |s: &str| {
        let (kind, tag) = s.split_once(' ')?;
        let tag = tag
            .trim()
            .strip_prefix("0x")
            .or_else(|| tag.trim().strip_prefix("0X"))?;
        Some((
            kind.to_ascii_lowercase(),
            u32::from_str_radix(tag, 16).ok()?,
        ))
    };
    match (tag(a), tag(b)) {
        (Some(a), Some(b)) => a == b,
        _ => a.eq_ignore_ascii_case(b),
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct Message {
    #[serde(deserialize_with = "lenient")]
    pub id: String,
    #[serde(rename = "@odata.etag", deserialize_with = "lenient")]
    pub etag: Option<String>,
    #[serde(rename = "@odata.type", deserialize_with = "lenient")]
    pub kind: Option<String>,
    /// Only in answers to delta queries: the message has left the folder.
    #[serde(rename = "@removed")]
    pub removed: Option<Value>,
    #[serde(deserialize_with = "lenient")]
    pub change_key: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub conversation_id: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub parent_folder_id: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub received_date_time: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub sent_date_time: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub last_modified_date_time: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub subject: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub from: Option<Recipient>,
    #[serde(deserialize_with = "lenient")]
    pub sender: Option<Recipient>,
    #[serde(deserialize_with = "readable")]
    pub to_recipients: Vec<Recipient>,
    #[serde(deserialize_with = "readable")]
    pub cc_recipients: Vec<Recipient>,
    #[serde(deserialize_with = "readable")]
    pub bcc_recipients: Vec<Recipient>,
    #[serde(deserialize_with = "readable")]
    pub reply_to: Vec<Recipient>,
    #[serde(deserialize_with = "truth")]
    pub is_read: Option<bool>,
    #[serde(deserialize_with = "truth")]
    pub is_draft: Option<bool>,
    #[serde(deserialize_with = "truth")]
    pub has_attachments: Option<bool>,
    #[serde(deserialize_with = "lenient")]
    pub flag: Option<Flag>,
    #[serde(deserialize_with = "lenient")]
    pub categories: Option<Vec<String>>,
    #[serde(deserialize_with = "lenient")]
    pub importance: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub internet_message_id: Option<String>,
    #[serde(deserialize_with = "readable")]
    pub internet_message_headers: Vec<Header>,
    #[serde(deserialize_with = "lenient")]
    pub body_preview: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub body: Option<Text>,
    #[serde(deserialize_with = "readable")]
    pub single_value_extended_properties: Vec<Extended>,
    /// `None` if they were not asked for.
    #[serde(deserialize_with = "attachments")]
    pub attachments: Option<Vec<Attachment>>,
    /// There are more than the service puts into such an answer.
    #[serde(rename = "attachments@odata.nextLink", deserialize_with = "present")]
    pub more_attachments: bool,
}

fn attachments<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Vec<Attachment>>, D::Error> {
    readable(d).map(Some)
}

impl Message {
    pub fn extended(&self, id: &str) -> Option<&str> {
        extended(&self.single_value_extended_properties, id)
    }
    /// Seconds, or `None` if the service does not say.
    pub fn received(&self) -> Option<i64> {
        self.received_date_time
            .as_deref()
            .and_then(crate::time::parse)
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct Flag {
    #[serde(deserialize_with = "lenient")]
    pub flag_status: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Header {
    #[serde(deserialize_with = "lenient")]
    pub name: String,
    #[serde(deserialize_with = "lenient")]
    pub value: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct Text {
    #[serde(deserialize_with = "lenient")]
    pub content_type: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub content: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct Recipient {
    pub email_address: EmailAddress,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct EmailAddress {
    #[serde(deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub address: Option<String>,
}

impl Recipient {
    pub fn new(address: &str) -> Self {
        Self {
            email_address: EmailAddress {
                name: None,
                address: Some(address.to_owned()),
            },
        }
    }
    pub fn named(name: &str, address: &str) -> Self {
        let mut new = Self::new(address);
        new.email_address.name = Some(name.to_owned()).filter(|n| !n.is_empty());
        new
    }
    /// `None` for a recipient without an address, such as a distribution list that is gone.
    pub fn address(&self) -> Option<Address> {
        let address = self.email_address.address.as_deref()?.trim();
        (!address.is_empty()).then(|| Address::new(self.email_address.name.as_deref(), address))
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct Attachment {
    #[serde(rename = "@odata.type", deserialize_with = "lenient")]
    pub kind: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub id: String,
    #[serde(deserialize_with = "lenient")]
    pub name: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub content_type: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub size: u64,
    #[serde(deserialize_with = "truth")]
    pub is_inline: Option<bool>,
    #[serde(deserialize_with = "lenient")]
    pub content_id: Option<String>,
    /// Never wanted. Its presence shows that the service ignores what we select.
    #[serde(deserialize_with = "present")]
    pub content_bytes: bool,
}

/// Whether there is anything, without keeping it.
fn present<'de, D: Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    let raw = <&RawValue>::deserialize(d)?;
    Ok(raw.get() != "null")
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct Category {
    #[serde(deserialize_with = "lenient")]
    pub id: String,
    #[serde(deserialize_with = "lenient")]
    pub display_name: String,
    #[serde(deserialize_with = "lenient")]
    pub color: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn odd_properties_do_not_spoil_the_rest() {
        let page: Page<Message> = serde_json::from_str(
            r#"{"@odata.nextLink":"n","value":[
                {"id":"a","isRead":"true","categories":null,"flag":5,"subject":["x"],"toRecipients":[
                    {"emailAddress":{"address":"a@b.example","name":7}},{"emailAddress":null},"x",{}]},
                7, null, "text",
                {"id":"b","isRead":false,"categories":["A"],"bodyPreview":null,"unknown":{"deep":[1]}},
                {"id":"c","@removed":{"reason":"deleted"}}]}"#,
        )
        .unwrap();
        let messages = &page.value.items;
        assert!(!page.value.whole);
        assert_eq!(
            messages.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["a", "b", "c"]
        );
        let a = &messages[0];
        assert_eq!(
            (a.is_read, a.subject.as_deref(), a.categories.is_none()),
            (Some(true), None, true)
        );
        let to: Vec<_> = a
            .to_recipients
            .iter()
            .filter_map(Recipient::address)
            .collect();
        assert_eq!(to, [Address::new(None, "a@b.example")]);
        assert!(messages[2].removed.is_some() && messages[1].removed.is_none());
        assert_eq!(page.next.as_deref(), Some("n"));
        // Previews are cut off after so many UTF-16 units.
        let half: Message = serde_json::from_str(r#"{"id":"a","bodyPreview":"x\ud83d"}"#).unwrap();
        assert_eq!(half.body_preview.as_deref(), Some("x\u{fffd}"));
    }

    #[test]
    fn a_page_without_a_list_says_nothing() {
        for (body, whole) in [
            ("{}", false),
            (r#"{"value":null}"#, false),
            (r#"{"value":{"a":1}}"#, false),
            (r#"{"value":[]}"#, true),
        ] {
            let page: Page<Message> = serde_json::from_str(body).unwrap();
            assert_eq!(
                (page.value.items.len(), page.value.whole),
                (0, whole),
                "{body}"
            );
        }
    }

    #[test]
    fn property_ids_are_compared_by_meaning() {
        let list = [Extended {
            id: "Integer 0xe08".into(),
            value: Some("12".into()),
        }];
        assert_eq!(extended(&list, "Integer 0x0E08"), Some("12"));
        assert_eq!(extended(&list, "String 0x0E08"), None);
        assert_eq!(extended(&list, "Integer 0x0E09"), None);
    }

    #[test]
    fn content_that_nobody_asked_for_is_noticed() {
        let a: Attachment = serde_json::from_str(r#"{"id":"1","contentBytes":"AAAA"}"#).unwrap();
        assert!(a.content_bytes);
        let a: Attachment = serde_json::from_str(r#"{"id":"1","contentBytes":null}"#).unwrap();
        assert!(!a.content_bytes);
    }
}
