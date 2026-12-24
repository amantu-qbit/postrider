//! The names and addresses the user writes from.

use crate::compute::compute;
use crate::filters;
use crate::session::Session;
use pr_mime::{ComposeContext, clean_html, wire_address};
use pr_types::api::{AppEvent, CryptoScheme, Identity, IdentityRef};
use pr_types::{Error, ErrorKind, Result};
use std::sync::Arc;

const MAX_NAME: usize = 300;
/// RFC 5321 allows this much between the angle brackets, less the brackets themselves.
const MAX_ADDRESS: usize = 254;
/// Of a signature, without the pictures in it.
const MAX_SIGNATURE: usize = 100 << 10;
/// Of all pictures in a signature together, in the form in which they are part of the HTML. They go out
/// with every message.
const MAX_PICTURES: usize = 2 << 20;
/// More than this is not even looked at. What an office program puts on the clipboard can be a hundred
/// times larger than what is left of it.
const MAX_PASTED: usize = 4 << 20;

/// `identities.save`
pub(crate) async fn save_identity(s: &Arc<Session>, req: Identity) -> Result<Identity> {
    let mut i = req;
    i.name = name(&i.name)?;
    i.email = address(&i.email)?;
    i.reply_to = i
        .reply_to
        .as_deref()
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .map(address)
        .transpose()?;
    i.signature_html = signature(s, i.signature_html).await?;
    key(s, i.pgp_key.as_deref(), CryptoScheme::OpenPgp).await?;
    key(s, i.smime_cert.as_deref(), CryptoScheme::Smime).await?;
    let me = s.clone();
    s.finish(async move {
        let saved = me.store.save_identity(i).await?;
        me.send(AppEvent::AccountsChanged);
        filters::account_changed(&me, saved.account_id);
        filters::addresses_changed(&me, saved.account_id);
        Ok(saved)
    })
    .await
}

/// `identities.delete`. The store keeps the last one, and makes another the default if necessary.
pub(crate) async fn delete_identity(s: &Arc<Session>, req: IdentityRef) -> Result<()> {
    let me = s.clone();
    s.finish(async move {
        let id = req.identity_id;
        let accounts = me.store.accounts().await?;
        let of = accounts
            .iter()
            .find(|a| a.identities.iter().any(|i| i.id == id));
        me.store.delete_identity(id).await?;
        me.send(AppEvent::AccountsChanged);
        if let Some(account) = of {
            filters::account_changed(&me, account.id);
            filters::addresses_changed(&me, account.id);
        }
        Ok(())
    })
    .await
}

fn name(typed: &str) -> Result<String> {
    let name = typed.trim();
    // The two at the end are line breaks that Unicode does not count among the control characters.
    if name.contains(|c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')) {
        return Err(Error::invalid(
            "The name contains a character that cannot be sent. Type it again.",
        ));
    }
    if name.len() > MAX_NAME {
        return Err(Error::invalid("The name is too long"));
    }
    Ok(name.to_owned())
}

fn address(typed: &str) -> Result<String> {
    let invalid = || Error::invalid("This is not an email address");
    let typed = typed.trim();
    let (local, domain) = typed.rsplit_once('@').ok_or_else(invalid)?;
    // Would be allowed in quotes, and is a slip without them.
    let is_quoted = local.len() > 2 && local.starts_with('"') && local.ends_with('"');
    if !is_quoted && local.contains(|c: char| c.is_whitespace() || "()<>[]:;@\\,\"".contains(c)) {
        return Err(invalid());
    }
    let address = format!("{local}@{}", domain.strip_suffix('.').unwrap_or(domain));
    if address.len() > MAX_ADDRESS || domain.contains(char::is_whitespace) {
        return Err(invalid());
    }
    // It stays as it was typed, but it has to be possible to send it.
    wire_address(&address, true).map_err(|_| invalid())?;
    Ok(address)
}

async fn signature(s: &Session, html: String) -> Result<String> {
    if html.trim().is_empty() {
        return Ok(String::new());
    }
    if html.len() > MAX_PASTED {
        return Err(Error::invalid(
            "The signature is too large. Use smaller pictures.",
        ));
    }
    let base = s.options.clone();
    let clean = move || {
        let context = ComposeContext {
            resource_base: &base.resource_base,
            ..ComposeContext::default()
        };
        clean_html(&html, &context)
    };
    let html = compute(clean).await?;
    let pictures = picture_bytes(&html);
    if pictures > MAX_PICTURES {
        return Err(Error::invalid(
            "The pictures in the signature are too large. They would be sent with every message.",
        ));
    }
    if html.len() - pictures > MAX_SIGNATURE {
        return Err(Error::invalid("The signature is too long"));
    }
    Ok(html)
}

/// How much of cleaned HTML are pictures. The sanitiser writes all of them in the same way.
fn picture_bytes(html: &str) -> usize {
    html.split(" src=\"data:")
        .skip(1)
        .map(|rest| rest.find('"').unwrap_or(rest.len()))
        .sum()
}

/// Whether there is a key that this identity can sign with.
async fn key(s: &Session, fingerprint: Option<&str>, scheme: CryptoScheme) -> Result<()> {
    let Some(fingerprint) = fingerprint else {
        return Ok(());
    };
    let missing = || {
        Error::invalid("The key for signing is not on this device. Choose another one, or none.")
    };
    match s.store.key(fingerprint).await {
        Ok(found) if found.key.scheme == scheme && found.key.private => Ok(()),
        Ok(_) => Err(missing()),
        Err(e) if e.kind == ErrorKind::NotFound => Err(missing()),
        Err(e) => Err(e),
    }
}
