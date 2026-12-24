//! Who wrote a message and to whom, for everybody who answers or forwards it.
//!
//! The headers of a message can be changed by anybody on its way. For one that was encrypted this is a way
//! to its text: take it, add an address to Cc, send it on, and wait for "Reply all" with everything quoted
//! below. Programs therefore write the headers a second time where the encryption or a signature covers
//! them (RFC 9788), and an answer goes only to the people who are named there.

use pr_mime::Protection;
use pr_types::{Address, MessageHeaders};
use std::collections::HashSet;

/// See the [module](self).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Correspondents {
    pub from: Vec<Address>,
    pub reply_to: Vec<Address>,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    /// These lists were inside of the encryption, or a good signature covers them. Otherwise they are those
    /// of the ordinary headers.
    pub protected: bool,
    /// Who is named in the ordinary headers, but not in the lists above although they are protected. The
    /// author has not written to them: they never get an answer by themselves, and whoever does not show
    /// one of them to the user should at least say so.
    pub added: Vec<Address>,
}

/// More of them do not make it any clearer that something is wrong.
const MAX_ADDED: usize = 100;

impl Correspondents {
    /// Whom an answer is for, without the other recipients.
    pub fn answer_to(&self) -> &[Address] {
        if self.reply_to.is_empty() {
            &self.from
        } else {
            &self.reply_to
        }
    }

    /// As everybody on the way could read and change it.
    pub(super) fn outside(h: &MessageHeaders) -> Self {
        Self {
            from: h.from.clone(),
            reply_to: h.reply_to.clone(),
            to: h.to.clone(),
            cc: h.cc.clone(),
            ..Self::default()
        }
    }

    /// As it is written in what was signed or encrypted. `outside` are the ordinary headers.
    ///
    /// Some programs protect nothing but the subject, and then there is no answer to the question. But a
    /// program that protects one of these lists protects all that it has: if there is no Cc in there, the one
    /// outside was added.
    pub(super) fn inside(h: &MessageHeaders, outside: &MessageHeaders) -> Option<Self> {
        if lists(h).iter().all(|l| l.is_empty()) {
            return None;
        }
        let mut named: HashSet<String> = lists(h).into_iter().flatten().map(comparable).collect();
        let others = lists(outside)
            .into_iter()
            .flatten()
            .filter(|a| named.insert(comparable(a)));
        let added = others.take(MAX_ADDED).cloned().collect();
        Some(Self {
            protected: true,
            added,
            ..Self::outside(h)
        })
    }

    /// Rough size in memory.
    pub(super) fn weight(&self) -> usize {
        (self.from.len() + self.reply_to.len() + self.to.len() + self.cc.len() + self.added.len())
            * 100
    }
}

/// The headers that a signature or an encryption covers. They stand in front of what was signed, and that
/// may be a part of what came out of the encryption. `headers` are those in front of `entity`.
pub(super) fn covered(
    entity: &[u8],
    headers: &MessageHeaders,
    protection: Option<&Protection>,
) -> MessageHeaders {
    match protection {
        Some(Protection::Signed { signed, .. }) => pr_mime::part_raw(entity, signed)
            .map(pr_mime::parse_headers)
            .unwrap_or_default(),
        _ => headers.clone(),
    }
}

fn lists(h: &MessageHeaders) -> [&[Address]; 4] {
    [&h.from, &h.reply_to, &h.to, &h.cc]
}

/// The same for two ways to write an address.
fn comparable(a: &Address) -> String {
    pr_mime::wire_address(&a.email, true)
        .unwrap_or_else(|_| a.email.trim().to_owned())
        .to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(raw: &str) -> MessageHeaders {
        pr_mime::parse_headers(
            format!("{raw}\r\n\r\n")
                .replace("\r\n", "\n")
                .replace('\n', "\r\n")
                .as_bytes(),
        )
    }
    fn emails(list: &[Address]) -> Vec<&str> {
        list.iter().map(|a| a.email.as_str()).collect()
    }

    #[test]
    fn what_is_inside_counts_and_the_rest_was_added() {
        let outside = "From: Ann <ann@example.org>\nTo: me@example.com, eve@evil.example\nCc: Bob <bob@example.net>, mallory@evil.example";
        type List = &'static [&'static str];
        let cases: &[(&str, &str, List, List, List, List)] = &[
            // Inside, outside, whom to answer, To, Cc, added.
            (
                "From: Ann <ann@example.org>\nTo: me@example.com\nCc: bob@example.net",
                outside,
                &["ann@example.org"],
                &["me@example.com"],
                &["bob@example.net"],
                &["eve@evil.example", "mallory@evil.example"],
            ),
            // Without a Cc inside, there was none.
            (
                "From: ann@example.org\nTo: me@example.com",
                "From: ann@example.org\nTo: me@example.com\nCc: mallory@evil.example",
                &["ann@example.org"],
                &["me@example.com"],
                &[],
                &["mallory@evil.example"],
            ),
            (
                "From: ann@example.org",
                "From: ann@example.org\nCc: mallory@evil.example",
                &["ann@example.org"],
                &[],
                &[],
                &["mallory@evil.example"],
            ),
            // Somebody wants to have the answer.
            (
                "From: ann@example.org\nTo: me@example.com",
                "From: ann@example.org\nReply-To: mallory@evil.example\nTo: me@example.com",
                &["ann@example.org"],
                &["me@example.com"],
                &[],
                &["mallory@evil.example"],
            ),
            (
                "From: ann@example.org\nTo: me@example.com",
                "From: Mallory <mallory@evil.example>\nTo: me@example.com",
                &["ann@example.org"],
                &["me@example.com"],
                &[],
                &["mallory@evil.example"],
            ),
            // The author does.
            (
                "From: ann@example.org\nReply-To: team@example.org\nTo: me@example.com",
                "From: ann@example.org\nTo: me@example.com",
                &["team@example.org"],
                &["me@example.com"],
                &[],
                &[],
            ),
            // The recipients are nobody's business.
            (
                "From: ann@example.org\nTo: me@example.com, bob@example.net",
                "From: ann@example.org\nTo: hidden-recipients: ;",
                &["ann@example.org"],
                &["me@example.com", "bob@example.net"],
                &[],
                &[],
            ),
            // Written in another way.
            (
                "From: ann@example.org\nTo: jörg@münchen.example",
                "From: Ann <Ann@Example.ORG>\nTo: Jörg <jörg@xn--mnchen-3ya.example>",
                &["ann@example.org"],
                &["jörg@münchen.example"],
                &[],
                &[],
            ),
        ];
        for (inside, outside, answer, to, cc, added) in cases {
            let c = Correspondents::inside(&headers(inside), &headers(outside)).unwrap();
            assert!(c.protected);
            assert_eq!(
                (emails(c.answer_to()), emails(&c.to), emails(&c.cc)),
                (answer.to_vec(), to.to_vec(), cc.to_vec()),
                "{inside}"
            );
            assert_eq!(emails(&c.added), added.to_vec(), "{inside}");
        }
    }

    #[test]
    fn a_protected_subject_says_nothing_about_the_recipients() {
        let outside = headers("From: ann@example.org\nTo: me@example.com");
        assert_eq!(
            Correspondents::inside(&headers("Subject: The heist"), &outside),
            None
        );
        let c = Correspondents::outside(&outside);
        assert!(!c.protected && c.added.is_empty());
        assert_eq!(emails(c.answer_to()), ["ann@example.org"]);
    }

    #[test]
    fn many_recipients_take_no_time() {
        let many: Vec<String> = (0..20_000)
            .map(|n| format!("guest{n}@evil.example"))
            .collect();
        let outside = headers(&format!("From: ann@example.org\nCc: {}", many.join(",\n ")));
        let started = std::time::Instant::now();
        let c = Correspondents::inside(&headers("From: ann@example.org"), &outside).unwrap();
        assert_eq!(c.added.len(), MAX_ADDED);
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }
}
