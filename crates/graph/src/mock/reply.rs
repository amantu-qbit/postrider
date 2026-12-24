//! Answers.

use bytes::Bytes;
use serde_json::{Value, json};

/// An answer before it is written down.
#[derive(Debug, Clone)]
pub(super) struct Reply {
    pub status: u16,
    pub headers: Vec<(&'static str, String)>,
    pub body: Content,
}

#[derive(Debug, Clone)]
pub(super) enum Content {
    Nothing,
    Json(String),
    Raw(&'static str, Bytes),
}

/// An answer that says no.
pub(super) type Refused = Box<Reply>;

impl Reply {
    pub fn empty(status: u16) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: Content::Nothing,
        }
    }
    pub fn json(status: u16, body: &Value) -> Self {
        Self {
            body: Content::Json(body.to_string()),
            ..Self::empty(status)
        }
    }
    pub fn raw(mime: &'static str, data: Bytes) -> Self {
        Self {
            body: Content::Raw(mime, data),
            ..Self::empty(200)
        }
    }
    pub fn error(status: u16, code: &str, message: &str) -> Self {
        let inner =
            json!({"date": "2026-12-23T09:00:00", "request-id": "0", "client-request-id": "0"});
        Self::json(
            status,
            &json!({"error": {"code": code, "message": message, "innerError": inner}}),
        )
    }
    pub fn header(mut self, name: &'static str, value: impl ToString) -> Self {
        self.headers.push((name, value.to_string()));
        self
    }
}

pub(super) fn refuse<T>(status: u16, code: &str, message: &str) -> Result<T, Refused> {
    Err(Box::new(Reply::error(status, code, message)))
}

pub(super) fn not_found<T>() -> Result<T, Refused> {
    refuse(
        404,
        "ErrorItemNotFound",
        "The specified object was not found in the store.",
    )
}
