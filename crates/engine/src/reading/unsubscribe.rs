//! A request to be taken off a mailing list.

use super::letters::{auth_server, invited, post, verdict};
use super::remote;
use crate::compute::compute;
use crate::session::Session;
use pr_mime::{Content, OutgoingHeaders};
use pr_types::api::{AuthVerdict, Unsubscribe, UnsubscribeRes};
use pr_types::{Error, ErrorKind, MessageHeaders, MessageId, Result};
use std::sync::Arc;

/// How the user can unsubscribe, as far as the sender is to be trusted with it.
pub(super) fn ways_out(h: &MessageHeaders, auth: &AuthVerdict) -> Option<Unsubscribe> {
    // Whoever forges a sender only wants to know that somebody reads this.
    if auth.dmarc == Some(false) {
        return None;
    }
    let is_https = |u: &&String| {
        u.get(..8)
            .is_some_and(|s| s.eq_ignore_ascii_case("https://"))
    };
    let url = h.list_unsubscribe.iter().find(is_https).cloned();
    // Without what else a sender would like us to write.
    let mailto = h.list_unsubscribe.iter().find_map(|u| {
        let mail = pr_mime::parse_mailto(u)?;
        let to = encoded(&mail.to.first()?.email);
        Some(match mail.subject.as_str() {
            "" => format!("mailto:{to}"),
            subject => format!("mailto:{to}?subject={}", encoded(subject)),
        })
    });
    let one_click = url.is_some() && h.list_unsubscribe_one_click && auth.dkim == Some(true);
    (url.is_some() || mailto.is_some()).then_some(Unsubscribe {
        one_click,
        url,
        mailto,
    })
}

fn encoded(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~@".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `messages.unsubscribe`
pub(super) async fn unsubscribe(s: &Arc<Session>, id: MessageId) -> Result<UnsubscribeRes> {
    let session = s.clone();
    // A request that was sent cannot be taken back, so its result had better be known.
    s.finish(async move { leave(&session, id).await }).await
}

async fn leave(s: &Arc<Session>, id: MessageId) -> Result<UnsubscribeRes> {
    let m = s.store.message(id).await?;
    let auth = verdict(auth_server(s, m.account_id), &m.headers).await?;
    let headers = m.headers.clone();
    let Some(way) = compute(move || ways_out(&headers, &auth)).await? else {
        return Err(Error::invalid(
            "This message does not say how to unsubscribe",
        ));
    };
    if let Some(url) = way.url.as_deref().filter(|_| way.one_click) {
        return match remote::one_click(s, url).await {
            Ok(()) => Ok(UnsubscribeRes {
                done: true,
                open_url: None,
            }),
            Err(e) if e.is_transient() || e.kind == ErrorKind::Cancelled => Err(e),
            // The page may be able to explain what its other half cannot do. A mail instead would come
            // as a surprise, since the user has agreed to something else.
            Err(_) => Ok(UnsubscribeRes {
                done: false,
                open_url: way.url,
            }),
        };
    }
    let Some(mail) = way.mailto.as_deref().and_then(pr_mime::parse_mailto) else {
        return Ok(UnsubscribeRes {
            done: false,
            open_url: way.url,
        });
    };
    let account = s.store.account(m.account_id).await?;
    let me = invited(&account, &m.headers);
    let mut headers = OutgoingHeaders::new(me.clone(), s.now());
    headers.to = mail.to.into_iter().take(1).collect();
    headers.subject = if mail.subject.is_empty() {
        "unsubscribe".to_owned()
    } else {
        mail.subject
    };
    // Some robots look here for what they are to do.
    let content = Content {
        text: Some("unsubscribe\n".to_owned()),
        ..Content::default()
    }
    .into_entity()
    .await?;
    post(s, m.account_id, &headers, &content, &me.email, false, None).await?;
    Ok(UnsubscribeRes {
        done: true,
        open_url: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(unsubscribe: &[&str], one_click: bool) -> MessageHeaders {
        MessageHeaders {
            list_unsubscribe: unsubscribe.iter().map(|u| (*u).to_owned()).collect(),
            list_unsubscribe_one_click: one_click,
            ..MessageHeaders::default()
        }
    }

    #[test]
    fn ways_to_leave_a_list() {
        let passed = AuthVerdict {
            dkim: Some(true),
            dmarc: Some(true),
            ..AuthVerdict::default()
        };
        let unknown = AuthVerdict::default();
        let forged = AuthVerdict {
            dkim: Some(true),
            dmarc: Some(false),
            ..AuthVerdict::default()
        };
        let both = [
            "mailto:leave@list.example?subject=off%20list%201&cc=x@y.example&body=hi",
            "https://list.example/u?1",
        ];

        let way = ways_out(&headers(&both, true), &passed).unwrap();
        assert!(way.one_click);
        assert_eq!(way.url.as_deref(), Some("https://list.example/u?1"));
        // Neither copies nor a text.
        assert_eq!(
            way.mailto.as_deref(),
            Some("mailto:leave@list.example?subject=off%20list%201")
        );

        // One click needs the header for it, an address with `https:`, and a sender who was checked.
        assert!(!ways_out(&headers(&both, false), &passed).unwrap().one_click);
        assert!(!ways_out(&headers(&both, true), &unknown).unwrap().one_click);
        assert!(
            !ways_out(&headers(&both[..1], true), &passed)
                .unwrap()
                .one_click
        );
        assert!(ways_out(&headers(&["http://list.example/u"], true), &passed).is_none());
        assert!(ways_out(&headers(&["mailto:"], true), &passed).is_none());
        assert!(ways_out(&headers(&[], true), &passed).is_none());
        // Whoever is not who they claim to be only wants to see who reads this.
        assert!(ways_out(&headers(&both, true), &forged).is_none());
    }
}
