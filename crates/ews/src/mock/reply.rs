//! What an operation gives back.

use super::xml;

/// The server does not do something, for a reason with a code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Refused {
    pub code: String,
    pub text: String,
    /// Named values for a program to read.
    pub values: Vec<(&'static str, String)>,
}

impl Refused {
    pub fn new(code: &str, text: &str) -> Self {
        Self {
            code: code.to_owned(),
            text: text.to_owned(),
            values: Vec::new(),
        }
    }
}

pub(super) fn refuse<T>(code: &str, text: &str) -> Result<T, Refused> {
    Err(Refused::new(code, text))
}

/// One message of an answer: what comes after the code, or why there is nothing.
pub(super) type Outcome = Result<String, Refused>;

pub(super) enum Reply {
    /// A list of messages, of which each succeeds or fails on its own.
    Messages(Vec<Outcome>),
    /// Everything between the tags of the answer.
    Whole(String),
    /// Events for these subscriptions, until the time is over.
    Stream {
        subscriptions: Vec<String>,
        minutes: u64,
    },
}

/// One response message of an operation.
pub(super) fn message(operation: &str, outcome: &Outcome) -> String {
    let (class, content) = match outcome {
        Ok(content) => (
            "Success",
            format!("<m:ResponseCode>NoError</m:ResponseCode>{content}"),
        ),
        Err(refused) => ("Error", code(refused)),
    };
    let name = format!("m:{operation}ResponseMessage");
    format!("<{name} ResponseClass=\"{class}\">{content}</{name}>")
}

fn code(refused: &Refused) -> String {
    let values: String = refused
        .values
        .iter()
        .map(|(name, value)| format!("<t:Value Name=\"{name}\">{}</t:Value>", xml::escape(value)))
        .collect();
    let more = if values.is_empty() {
        values
    } else {
        format!("<m:MessageXml>{values}</m:MessageXml>")
    };
    format!(
        "<m:MessageText>{}</m:MessageText><m:ResponseCode>{}</m:ResponseCode>\
         <m:DescriptiveLinkKey>0</m:DescriptiveLinkKey>{more}",
        xml::escape(&refused.text),
        refused.code
    )
}

/// The answer to an operation as one element.
pub(super) fn body(operation: &str, reply: &Reply) -> String {
    let name = format!("{}Response", operation.trim_end_matches("Request"));
    match reply {
        Reply::Messages(all) => {
            let all: String = all
                .iter()
                .map(|outcome| message(operation, outcome))
                .collect();
            xml::answer(
                &name,
                &format!("<m:ResponseMessages>{all}</m:ResponseMessages>"),
            )
        }
        Reply::Whole(content) => xml::answer(&name, content),
        Reply::Stream { .. } => String::new(),
    }
}

/// What some operations say instead of a list: the outcome beside the result.
pub(super) fn beside(outcome: &Outcome) -> String {
    let message = match outcome {
        Ok(_) => {
            "<m:ResponseMessage ResponseClass=\"Success\"><m:ResponseCode>NoError</m:ResponseCode>\
                  </m:ResponseMessage>"
                .to_owned()
        }
        Err(refused) => format!(
            "<m:ResponseMessage ResponseClass=\"Error\">{}</m:ResponseMessage>",
            code(refused)
        ),
    };
    message + outcome.as_deref().unwrap_or_default()
}
