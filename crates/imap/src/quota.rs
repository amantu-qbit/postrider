//! How full the account is (RFC 2087, 9208).

use crate::{
    session::{LONG, Session},
    wire::{command::Command, cursor::Cursor, response::Response},
};
use pr_types::{Quota, Result};

/// The storage used and allowed for the inbox. `None` if there is no limit, or nobody says.
pub(crate) async fn quota(s: &mut Session) -> Result<Option<Quota>> {
    if !s.caps.has("QUOTA") {
        return Ok(None);
    }
    let mut limits = Vec::new();
    let mut roots: Vec<Vec<u8>> = Vec::new();
    let ask = Command::new("GETQUOTAROOT \"INBOX\"");
    let outcomes = s
        .run(&[ask], LONG, &mut |_, r| match r {
            Response::Quota(c) => limits.extend(storage(c)),
            Response::QuotaRoot(mut c) => {
                c.skip();
                while roots.len() < 5 && c.more() {
                    roots.extend(c.string().map(|s| s.into_owned()));
                }
            }
            _ => {}
        })
        .await?;
    if let Some(Err(refused)) = outcomes.into_iter().next() {
        return if refused.bad {
            Ok(None)
        } else {
            Err(refused.error)
        };
    }
    if limits.is_empty() && !roots.is_empty() {
        // Some servers only name them.
        let asks: Vec<Command> = roots
            .iter()
            .map(|r| Command::new("GETQUOTA ").string(r))
            .collect();
        s.run(&asks, LONG, &mut |_, r| {
            if let Response::Quota(c) = r {
                limits.extend(storage(c));
            }
        })
        .await?;
    }
    // The one that will be reached first.
    let fullness = |q: &Quota| {
        u128::from(q.used)
            .saturating_mul(1 << 40)
            .checked_div(q.limit.into())
    };
    Ok(limits.into_iter().max_by_key(fullness))
}

/// `"User quota" (STORAGE 10 512 MESSAGE 20 1000)`, in units of 1024 bytes.
fn storage(mut c: Cursor<'_>) -> Option<Quota> {
    c.string()?;
    if !c.eat(b'(') {
        return None;
    }
    while c.more() {
        let name = c.string()?.to_ascii_uppercase();
        let (used, limit) = (c.number()?, c.number()?);
        if name == b"STORAGE" && limit > 0 {
            return Some(Quota {
                used: used.saturating_mul(1024),
                limit: limit.saturating_mul(1024),
            });
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Scripted, connector, password};

    async fn ask(caps: &str, script: &str) -> Result<Option<Quota>> {
        let server = Scripted::new(&[&format!(
            "S: * PREAUTH [CAPABILITY IMAP4rev1 {caps}] ready\n{script}"
        )]);
        let mut s = connector(server.port, password("secret"))
            .open()
            .await
            .unwrap();
        let q = quota(&mut s).await;
        drop(s);
        server.finish();
        q
    }

    #[tokio::test]
    async fn the_limit_that_matters() {
        let q = ask(
            "QUOTA",
            "C: %a GETQUOTAROOT \"INBOX\"
             S: * QUOTAROOT INBOX \"User quota\" \"Domain\"
             S: * QUOTA \"Domain\" (MESSAGE 5 1000 STORAGE 1000 4000)
             S: * QUOTA \"User quota\" (STORAGE 90 100)
             S: * QUOTA {4}
             S: None ()
             S: %a OK",
        );
        assert_eq!(
            q.await.unwrap(),
            Some(Quota {
                used: 90 << 10,
                limit: 100 << 10
            })
        );
        let q = ask(
            "QUOTA QUOTASET",
            "C: %a GETQUOTAROOT \"INBOX\"
             S: * QUOTAROOT \"INBOX\" \"\"
             S: %a OK
             C: %b GETQUOTA \"\"
             S: * QUOTA \"\" (STORAGE 1 2)
             S: %b OK",
        );
        assert_eq!(
            q.await.unwrap(),
            Some(Quota {
                used: 1024,
                limit: 2048
            })
        );
    }

    #[tokio::test]
    async fn no_limit() {
        assert_eq!(ask("IDLE", "").await.unwrap(), None);
        for said in [
            "S: * QUOTAROOT INBOX\nS: %a OK",
            "S: * QUOTA \"\" (STORAGE 5 0)\nS: %a OK",
            "S: %a BAD what?",
        ] {
            assert_eq!(
                ask("QUOTA", &format!("C: %a GETQUOTAROOT \"INBOX\"\n{said}"))
                    .await
                    .unwrap(),
                None
            );
        }
        let e = ask(
            "QUOTA",
            "C: %a GETQUOTAROOT \"INBOX\"\nS: %a NO [UNAVAILABLE] later",
        )
        .await
        .unwrap_err();
        assert!(e.is_transient());
    }
}
