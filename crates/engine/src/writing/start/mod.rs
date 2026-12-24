//! `compose.start`: the beginning of a message.
//!
//! Nothing but an id is stored for it, and the files of a message that is forwarded. The interface asks again
//! when the user turns an answer into a forward, so there can be several beginnings for one message, and none of
//! them changes anything that can be seen.

mod answer;
mod recipients;
mod resume;
mod taken;
#[cfg(test)]
mod tests;

use super::people::{self, Own};
use super::{Beginning, drafts};
use crate::compute::compute;
use crate::session::Session;
use pr_mime::{ComposeContext, clean_html, html_to_text, parse_mailto, text_to_html};
use pr_types::api::{Account, ComposeFrom, CryptoScheme, Draft, DraftKind, Identity, Settings};
use pr_types::{AccountId, Error, Result};
use std::sync::Arc;

/// Where the user begins to write.
const EMPTY_LINE: &str = "<div><br></div>";

pub(super) async fn start(s: &Arc<Session>, from: ComposeFrom) -> Result<Draft> {
    match from {
        ComposeFrom::Blank { account_id } => blank(s, account_id).await,
        ComposeFrom::Mailto { url } => mailto(s, url).await,
        ComposeFrom::Template { template_id } => {
            let t = s.store.template(template_id).await?;
            let mut draft = blank(s, None).await?;
            draft.html = after(&drafts::cleaned(s, t.html).await?, &draft.html);
            draft.subject = t.subject;
            Ok(draft)
        }
        ComposeFrom::Reply { message_id, all } => answer::reply(s, message_id, all).await,
        ComposeFrom::Forward {
            message_id,
            as_attachment: false,
        } => answer::forward(s, message_id).await,
        ComposeFrom::Forward {
            message_id,
            as_attachment: true,
        } => answer::enclose(s, message_id).await,
        ComposeFrom::EditAsNew { message_id } => resume::again(s, message_id).await,
        ComposeFrom::Continue { message_id } => resume::go_on(s, message_id).await,
    }
}

async fn blank(s: &Arc<Session>, wanted: Option<AccountId>) -> Result<Draft> {
    let (settings, accounts) = tokio::try_join!(s.store.settings(), s.store.accounts())?;
    let of = |id: Option<AccountId>| accounts.iter().find(|a| Some(a.id) == id);
    // One that is switched off sends nothing, but whoever asks for it knows that.
    let account = of(wanted)
        .or_else(|| of(settings.default_account).filter(|a| a.enabled))
        .or_else(|| accounts.iter().find(|a| a.enabled))
        .or_else(|| accounts.first())
        .ok_or_else(|| Error::invalid("Add an account first"))?;
    let me = people::default_identity(account)
        .ok_or_else(|| Error::invalid("This account has no sender"))?;
    let mut draft = empty(s, &settings, account, me).await?;
    draft.html = opening(s, me).await?;
    s.writing.begin(draft.id, Beginning::default());
    Ok(draft)
}

/// Everything in the link is there to be seen before anything happens, also who would get a hidden copy. A link
/// cannot attach files.
async fn mailto(s: &Arc<Session>, url: String) -> Result<Draft> {
    let link = compute(move || {
        let link = parse_mailto(&url)?;
        let text = if link.body.trim().is_empty() {
            String::new()
        } else {
            text_to_html(&link.body)
        };
        Some((link, text))
    });
    let (link, text) = link
        .await?
        .ok_or_else(|| Error::invalid("This is not a link to an email address"))?;
    let mut draft = blank(s, None).await?;
    draft.html = after(&drafts::cleaned(s, text).await?, &draft.html);
    (draft.to, draft.cc, draft.bcc, draft.subject) = (link.to, link.cc, link.bcc, link.subject);
    Ok(draft)
}

/// Without a text, and with the ways of its sender.
async fn empty(
    s: &Arc<Session>,
    settings: &Settings,
    account: &Account,
    me: &Identity,
) -> Result<Draft> {
    let scheme = if me.pgp_key.is_none() && me.smime_cert.is_some() {
        CryptoScheme::Smime
    } else {
        CryptoScheme::OpenPgp
    };
    Ok(Draft {
        id: s.store.reserve_draft().await?,
        rev: 0,
        account_id: account.id,
        identity_id: me.id,
        related: None,
        thread_id: None,
        kind: DraftKind::New,
        to: Vec::new(),
        cc: Vec::new(),
        bcc: Vec::new(),
        subject: String::new(),
        html: String::new(),
        quote_html: None,
        quote_encrypted: false,
        plain_text: settings.compose_plain_text,
        attachments: Vec::new(),
        sign: me.sign_by_default && has_key(me, scheme),
        encrypt: false,
        scheme,
        crypto_chosen: false,
        request_receipt: false,
        high_priority: false,
        on_server: false,
        updated_at: s.now(),
    })
}

fn has_key(me: &Identity, scheme: CryptoScheme) -> bool {
    match scheme {
        CryptoScheme::OpenPgp => me.pgp_key.is_some(),
        CryptoScheme::Smime => me.smime_cert.is_some(),
    }
}

/// An empty line to write on, and the signature, with another empty line above it that keeps the two apart.
async fn opening(s: &Session, me: &Identity) -> Result<String> {
    let (options, signature) = (s.options.clone(), me.signature_html.clone());
    compute(move || {
        let context = ComposeContext {
            resource_base: &options.resource_base,
            ..ComposeContext::default()
        };
        let signature = clean_html(&signature, &context);
        if html_to_text(&signature).trim().is_empty() && !signature.contains("<img") {
            return EMPTY_LINE.to_owned();
        }
        format!("{EMPTY_LINE}{EMPTY_LINE}<div class=\"pr-signature\">{signature}</div>")
    })
    .await
}

/// What there is to say already comes in the place of the line to write on. Without a signature that line stays: it
/// is the only way to get behind a text that ends with a table.
fn after(text: &str, opening: &str) -> String {
    let rest = opening
        .strip_prefix(EMPTY_LINE)
        .filter(|rest| rest.starts_with(EMPTY_LINE) && !text.is_empty());
    format!("{text}{}", rest.unwrap_or(opening))
}

/// Who answers, and in the name of which account.
struct Writer {
    settings: Settings,
    accounts: Vec<Account>,
}

impl Writer {
    async fn load(s: &Session) -> Result<Self> {
        let (settings, accounts) = tokio::try_join!(s.store.settings(), s.store.accounts())?;
        Ok(Self { settings, accounts })
    }
    fn own(&self) -> Own<'_> {
        Own::of(&self.accounts)
    }
}
