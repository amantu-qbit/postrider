//! The automatic reply while the user is away. It is kept and sent by the server; nothing of it is stored
//! here.
//!
//! Many mail servers can do that themselves. IMAP has nothing for it, but the server for filters may be able
//! to ([`filters`]).

use crate::account::{Account, Arriving};
use crate::filters;
use crate::session::Session;
use pr_types::api::{AccountRef, SetVacationReq};
use pr_types::{AccountId, Error, ErrorKind, Result, Timestamp, Vacation};
use std::sync::Arc;

/// More than a header line may have.
const MAX_SUBJECT: usize = 900;
const MAX_MESSAGE: usize = 64 << 10;

/// An account whose servers may be asked.
async fn active(s: &Session, id: AccountId) -> Result<Arc<Account>> {
    let account = s.account(id)?;
    if !s.store.account(id).await?.enabled {
        return Err(Error::network("This account is switched off"));
    }
    Ok(account)
}

fn nobody_replies() -> Error {
    Error::unsupported(
        "The server of this account does not offer automatic replies. Perhaps the website of your \
         provider does.",
    )
}

/// `accounts.vacation`
pub(crate) async fn vacation(s: &Arc<Session>, req: AccountRef) -> Result<Vacation> {
    let account = active(s, req.account_id).await?;
    let call = account.link.provider.vacation();
    let mut v = match account.answer(&Arriving::default(), call).await {
        Err(e) if e.kind == ErrorKind::Unsupported => match &account.link.filters {
            // What goes wrong there says nothing about the account.
            Some(server) => filters::reply(server.as_ref()).await?,
            None => return Err(nobody_replies()),
        },
        answer => {
            account.heard(answer.as_ref().err());
            let v = answer?;
            if v.enabled {
                v
            } else {
                // Another computer, which uses the account in another way, may have set one there.
                filters::own_reply(&account).await.unwrap_or(v)
            }
        }
    };
    v.subject = one_line(&v.subject);
    v.message = lines(&v.message);
    v.message
        .truncate(v.message.floor_char_boundary(MAX_MESSAGE));
    Ok(v)
}

/// `accounts.set_vacation`
pub(crate) async fn set_vacation(s: &Arc<Session>, req: SetVacationReq) -> Result<()> {
    let account = active(s, req.account_id).await?;
    let mut v = req.vacation;
    v.subject = one_line(&v.subject);
    v.message = lines(&v.message);
    check(&v, s.now())?;
    let me = s.clone();
    // It can take several steps, and whoever closes the page does not want half of them.
    s.finish(async move {
        // Of two replies, only one would end when the user switches it off.
        let replies_itself = match &account.link.filters {
            Some(_) => account.link.provider.vacation().await.is_ok(),
            None => false,
        };
        let former = if replies_itself {
            filters::end_reply(&me, &account).await?
        } else {
            None
        };
        let call = account.link.provider.set_vacation(&v);
        let answer = account.answer(&Arriving::default(), call).await;
        if let (Err(_), Some(former), Some(server)) = (&answer, former, &account.link.filters) {
            // Nothing has changed then.
            let _ = filters::set_reply(&me, account.id, server.as_ref(), &former).await;
        }
        match answer {
            Err(e) if e.kind == ErrorKind::Unsupported => match &account.link.filters {
                Some(server) => filters::set_reply(&me, account.id, server.as_ref(), &v).await,
                // Some can reply, but not in this way, and say so.
                None if account.caps().vacation => Err(e),
                None => Err(nobody_replies()),
            },
            answer => {
                account.heard(answer.as_ref().err());
                if answer.is_ok() {
                    filters::reply_was_set(&me, account.id).await;
                }
                answer
            }
        }
    })
    .await
}

/// What is switched off can be stored as it is. Nobody gets to see it, and the user may finish it later.
fn check(v: &Vacation, now: Timestamp) -> Result<()> {
    let invalid = |why: &str| Err(Error::invalid(why));
    if v.subject.len() > MAX_SUBJECT {
        return invalid("The subject is too long");
    }
    if v.message.len() > MAX_MESSAGE {
        return invalid("The text is too long");
    }
    if !v.enabled {
        return Ok(());
    }
    if v.message.trim().is_empty() {
        return invalid("Write what the automatic reply should say");
    }
    if v.from
        .zip(v.until)
        .is_some_and(|(from, until)| from >= until)
    {
        return invalid("The automatic reply has to begin before it ends");
    }
    if v.until.is_some_and(|until| until <= now) {
        return invalid("The last day is over already. Choose a later one.");
    }
    Ok(())
}

/// Both are plain text. Characters that control something have no business in it, in neither direction.
fn lines(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .chars()
        .filter(|c| !c.is_control() || "\n\t".contains(*c))
        .collect()
}

fn one_line(text: &str) -> String {
    let spaced: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    spaced.split_whitespace().collect::<Vec<_>>().join(" ")
}
