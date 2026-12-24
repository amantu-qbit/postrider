//! Who a domain belongs to, and whether it is dressed up as another one.
//!
//! A false alarm costs more than a missed one: whoever has seen three wrong warnings does not read
//! the fourth. So a resemblance counts only if it is of a kind that hardly happens by accident, and
//! the pairs that do happen (`gmail.com` and `ymail.com`, `siemens.com` and `siemens.de`) are left
//! alone.

mod lists;
mod lookalike;
#[cfg(test)]
mod tests;

pub(in crate::reading) use lookalike::Neighbourhood;

use lists::{CHEAP, FREEMAIL, HOSTS};
use std::borrow::Cow;

/// What follows the `@`, in lower case and without a dot at the end.
pub(super) fn of(email: &str) -> Option<Cow<'_, str>> {
    let domain = email.rsplit_once('@')?.1.trim().trim_end_matches('.');
    if domain.is_empty() {
        return None;
    }
    Some(if domain.chars().any(char::is_uppercase) {
        Cow::Owned(domain.to_lowercase())
    } else {
        Cow::Borrowed(domain)
    })
}

/// The part of a domain that somebody has registered: `example.co.uk` for `mail.example.co.uk`. Where
/// everybody can have a name of their own, as on `github.io`, each of them stands for itself.
pub(crate) fn registered(domain: &str) -> &str {
    if domain.starts_with('[') {
        return domain;
    }
    let found = psl::domain_str(domain).unwrap_or(domain);
    if !HOSTS.contains(&found) {
        return found;
    }
    // With one name more.
    let third = domain.rmatch_indices('.').nth(2);
    third
        .and_then(|(dot, _)| domain.get(dot + 1..))
        .unwrap_or(domain)
}

/// Everybody can have an address there.
pub(super) fn is_freemail(registered: &str) -> bool {
    FREEMAIL.binary_search(&registered).is_ok()
}

/// Name and ending: `example` and `co.uk`.
fn split(registered: &str) -> (&str, &str) {
    registered.split_once('.').unwrap_or((registered, ""))
}

/// The same name below two endings that a company would use at the same time.
pub(super) fn are_siblings(a: &str, b: &str) -> bool {
    let ((name_a, top_a), (name_b, top_b)) = (split(a), split(b));
    name_a == name_b && !CHEAP.contains(&top_a) && !CHEAP.contains(&top_b)
}
