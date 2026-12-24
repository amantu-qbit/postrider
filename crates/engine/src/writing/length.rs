//! Texts that are so long that their end would get lost.
//!
//! Whoever cleans a text takes only so many elements of it, and leaves out the rest without a word. That is right
//! for what a stranger has written, and somebody only looks at. But what the user has written has to be complete, and
//! so has what they pass on, or they have to hear that it is not.

use super::original::Original;
use crate::compute::compute;
use pr_mime::{RenderInput, render};
use pr_types::{Error, MessageId, Result};

/// Fewer brackets and lines than this do not make too many elements.
const MANY: usize = 75_000;

/// Whether the end would be missing. Takes a processor for a while if the text is long.
fn is_cut(html: Option<&str>, text: Option<&str>) -> bool {
    let content = html.or(text).unwrap_or_default();
    let marks = content.bytes().filter(|b| b"<>\n".contains(b)).count();
    // To show it takes the same steps as to clean it, and tells.
    let shown = || {
        render(&RenderInput {
            message_id: MessageId(0),
            subject: "",
            text,
            html,
            parts: &[],
            resource_base: "",
            images: None,
            encrypted: false,
        })
    };
    marks > MANY && shown().truncated
}

/// What the user has written, or an error if it is too long.
pub(super) fn whole(html: String) -> Result<String> {
    if is_cut(Some(&html), None) {
        return Err(Error::quota(
            "This text is too long. Put a part of it into a file, and attach that.",
        ));
    }
    Ok(html)
}

/// Whether the end of this message is missing here, or would be in a draft.
pub(super) async fn is_too_long(o: &Original) -> Result<bool> {
    if o.is_cut() {
        return Ok(true);
    }
    let o = o.clone();
    compute(move || is_cut(o.html(), o.text())).await
}
