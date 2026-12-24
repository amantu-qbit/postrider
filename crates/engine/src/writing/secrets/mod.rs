//! What was encrypted stays encrypted (X7, X8).
//!
//! Somebody who answers an encrypted message can switch the encryption off, and a draft has a copy on a server.
//! Both would show others what they were not meant to read, and the user would hardly notice: the quote is folded
//! up, and nobody looks at the subject. So there is one function that says whether a draft may be seen from the
//! outside as it is, and everything that sends or uploads one asks it.
//!
//! The user edits the quote and copies sentences from it, so a mark in the HTML does not tell what it is. The
//! content does: [`words`] compares the draft with the original. If that cannot be opened at the moment, nobody
//! can tell, and then the answer is no.
//!
//! This is no protection against the author of the draft, who can always describe what they have read.

#[cfg(test)]
mod tests;
mod text;
mod words;

use super::original::Original;
use crate::compute::compute;
use crate::session::Session;
use pr_mime::{ComposeContext, clean_html, part_url, text_to_html};
use pr_types::api::Draft;
use pr_types::{Error, Result};
use std::sync::Arc;
use words::Secrets;

/// What somebody who is not a recipient can read of a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Outside {
    /// Only who writes to whom.
    Nothing,
    /// The subject as well, as with S/MIME.
    Subject,
    /// All of it. `but_files`: the user knows this of the files, and wants it.
    Everything { but_files: bool },
}

/// Whether the draft can be made into such a message. If not, the error is one for the user, of the kind
/// `Crypto`, and says what to do about it.
pub(super) async fn check(s: &Arc<Session>, draft: &Draft, outside: Outside) -> Result<()> {
    let but_files = match outside {
        Outside::Nothing => return Ok(()),
        Outside::Subject => true,
        Outside::Everything { but_files } => but_files,
    };
    if draft.quote_encrypted
        && let Some(found) = find(s, draft, outside == Outside::Subject).await?
    {
        return Err(Error::crypto(match found {
            Found::Quote => "The original was encrypted. Remove the quote or encrypt this message.",
            Found::Subject if outside == Outside::Subject => {
                "The subject was encrypted, and S/MIME does not hide it. Change the subject, or encrypt with OpenPGP."
            }
            Found::Subject => {
                "The subject was encrypted. Change the subject or encrypt this message."
            }
            Found::Text => {
                "Your text repeats something from the original, which was encrypted. Remove it or encrypt this message."
            }
            Found::PerhapsSubject if outside == Outside::Subject => {
                "The original was encrypted and cannot be opened at the moment, so nobody can tell whether your \
                 subject was a secret in it, and S/MIME does not hide it. Leave the subject empty, or encrypt with \
                 OpenPGP."
            }
            Found::PerhapsSubject => {
                "The original was encrypted and cannot be opened at the moment, so nobody can tell whether your \
                 subject was a secret in it. Leave the subject empty or encrypt this message."
            }
            Found::PerhapsText => {
                "The original was encrypted and cannot be opened at the moment, so nobody can tell whether your text \
                 repeats something from it. Encrypt this message."
            }
        }));
    }
    if !but_files && draft.attachments.iter().any(|a| a.was_encrypted) {
        return Err(Error::crypto(
            "A file in this message was encrypted. Remove it or encrypt this message.",
        ));
    }
    Ok(())
}

enum Found {
    Quote,
    Subject,
    Text,
    /// There is nothing to compare them with.
    PerhapsSubject,
    PerhapsText,
}

async fn find(s: &Arc<Session>, draft: &Draft, only_subject: bool) -> Result<Option<Found>> {
    let has_quote = draft
        .quote_html
        .as_ref()
        .is_some_and(|q| !q.trim().is_empty());
    if has_quote && !only_subject {
        return Ok(Some(Found::Quote));
    }
    let accounts = s.store.accounts().await?;
    let signatures = accounts
        .iter()
        .flat_map(|a| &a.identities)
        .map(|i| i.signature_html.clone());
    let signatures: Vec<String> = signatures.collect();
    let original = match draft.related {
        Some(id) => Original::load(s, id)
            .await
            .ok()
            .filter(|o| o.closed().is_none()),
        None => None,
    };
    let outside_subject = match draft.related {
        Some(id) if original.is_none() => s.store.message(id).await.ok().map(|m| m.headers.subject),
        _ => None,
    };
    let (options, subject, html) = (s.options.clone(), draft.subject.clone(), draft.html.clone());
    compute(move || {
        let context = ComposeContext {
            resource_base: &options.resource_base,
            ..ComposeContext::default()
        };
        // The user has written these, whoever else quotes them.
        let own = signatures
            .iter()
            .map(|t| clean_html(t, &context))
            .filter(|t| !t.is_empty());
        let own: Vec<String> = own.collect();
        let Some(o) = original else {
            return without_original(
                &subject,
                outside_subject.as_deref(),
                (!only_subject).then_some(&html),
                &own,
            );
        };
        let mut secrets = Secrets::default();
        // The way they stand in quotes.
        let texts = [
            o.html().map(|h| clean_html(h, &context)),
            o.text().map(text_to_html),
        ];
        texts.iter().flatten().for_each(|t| secrets.add_html(t));
        own.iter().for_each(|t| secrets.allow_html(t));
        if let Some(subject) = o.secret_subject() {
            secrets.add_subject(subject);
        }
        if secrets.are_in_subject(&subject) {
            return Some(Found::Subject);
        }
        let has_pictures = html.contains(&part_url(&options.resource_base, o.id(), ""));
        (!only_subject && (has_pictures || secrets.are_in_html(&html))).then_some(Found::Text)
    })
    .await
}

/// Then nothing is certain but the subject that everybody could read, and the signatures of the user.
fn without_original(
    subject: &str,
    outside: Option<&str>,
    html: Option<&String>,
    own: &[String],
) -> Option<Found> {
    // Programs that hide the subject put a few dots in its place, or say that the message is encrypted.
    let outside = outside.map(words::bare).unwrap_or_default();
    let was_open = words::count(&outside) > 0 && !outside.eq_ignore_ascii_case("encrypted message");
    let subject = words::bare(subject);
    if !was_open && words::count(&subject) > 0 && subject != outside {
        return Some(Found::PerhapsSubject);
    }
    let words_of = |html: &str| {
        let texts = text::streams(html).into_iter().map(|s| s.text);
        texts
            .collect::<Vec<_>>()
            .join(" ")
            .split_whitespace()
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let text = words_of(html?);
    (!text.is_empty() && !own.iter().any(|t| words_of(t) == text)).then_some(Found::PerhapsText)
}
