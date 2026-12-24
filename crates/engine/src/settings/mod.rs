//! The settings, and what follows when one of them changes.
//!
//! The interface sends all of them for every change, so they are taken one after the other, in the order
//! in which they come. Only what differs from before is checked and carried out. A choice that made sense
//! once, like an account to write from that is gone by now, must not keep the user from changing the
//! colours.
//!
//! The password of the proxy is a part of the settings in memory, where the network needs it. In the store
//! it is a secret of its own, and whatever goes to the interface goes through [`shown`].

use crate::app::shown;
use crate::session::Session;
use pr_net::Proxy;
use pr_store::Store;
use pr_types::api::{AppEvent, OAuthClient, ProxySettings, Settings};
use pr_types::{Error, OAuthProvider, Result, Secret};
use secrecy::ExposeSecret;
use std::sync::Arc;

/// Under this name the vault has the password of the proxy.
const PROXY_PASSWORD: &str = "proxy_password";

/// Seconds for which sending can be undone.
const UNDO_SEND: [u32; 5] = [0, 5, 10, 20, 30];
const MINUTES_PER_DAY: u32 = 24 * 60;
/// There is a handful of providers that need a client id.
const MAX_CLIENTS: usize = 40;
/// Longest client id, secret, issuer or user name. All of them are much shorter.
const MAX_TEXT: usize = 512;
/// Emoji that have been used lately. The interface shows a few rows of them.
const MAX_EMOJI: usize = 100;
/// The longest emoji, a family of four with the colour of everybody's skin, has 41 bytes.
const MAX_EMOJI_BYTES: usize = 64;
/// The longest tag of a language that anybody uses, such as `zh-Hant-TW`, has far less.
const MAX_LANGUAGE: usize = 35;

/// `settings.set`. The answer is what the interface may see: without the password of the proxy.
///
/// Locking by itself needs a passphrase, so it is told whether there is one.
pub(crate) async fn set(s: &Arc<Session>, new: Settings, passphrase_set: bool) -> Result<Settings> {
    // Asked for here and not in the task below, so that the order stays that of the requests.
    let turn = s.about.settings.clone().lock_owned().await;
    let me = s.clone();
    s.finish(async move {
        let old = me.settings();
        let new = check(&me, &old, new, passphrase_set).await?;
        if new == *old {
            return Ok(shown(&new));
        }
        store(&me.store, &old, &new).await?;
        me.set_settings(new.clone());
        // What follows can take a while, and works with whatever the settings are by then.
        drop(turn);
        follow(&me, &old, &new).await;
        Ok(shown(&new))
    })
    .await
}

/// The settings as the session needs them: with the password of the proxy.
pub(crate) async fn load(store: &Store) -> Result<Settings> {
    let mut settings = store.settings().await?;
    if let Some(proxy) = settings.proxy.as_mut().filter(|p| p.username.is_some()) {
        match store.secret(None, PROXY_PASSWORD).await {
            Ok(found) => proxy.password = found.map(|p| Secret::from(p.expose_secret())),
            // The proxy will turn us away, and the user can enter it again. Without the settings they could not.
            Err(error) => tracing::warn!(%error, "the password of the proxy cannot be read"),
        }
    }
    Ok(settings)
}

// ── Checking ──

/// Whether what has changed makes sense, and what to make of it.
async fn check(
    s: &Session,
    old: &Settings,
    mut new: Settings,
    passphrase_set: bool,
) -> Result<Settings> {
    let invalid = |why: &str| Err(Error::invalid(why));
    if new.undo_send_secs != old.undo_send_secs && !UNDO_SEND.contains(&new.undo_send_secs) {
        return invalid("Sending can be undone for 5, 10, 20 or 30 seconds, or not at all");
    }
    let quiet = (new.quiet_from, new.quiet_until);
    if quiet != (old.quiet_from, old.quiet_until) && quiet.0.max(quiet.1) >= MINUTES_PER_DAY {
        return invalid("Quiet hours have to begin and end within a day");
    }
    if new.auto_lock_minutes != old.auto_lock_minutes
        && new.auto_lock_minutes > 0
        && !passphrase_set
    {
        return invalid("Set a passphrase first. Without one, nobody could be kept out.");
    }
    if let Some(id) = new.default_account
        && !s.store.accounts().await?.iter().any(|a| a.id == id)
    {
        if new.default_account != old.default_account {
            return invalid("The account to write from no longer exists. Choose another one.");
        }
        new.default_account = None;
    }
    if new.oauth_clients != old.oauth_clients {
        new.oauth_clients = check_clients(new.oauth_clients)?;
    }
    new.proxy = match new.proxy {
        Some(p) => Some(check_proxy(old.proxy.as_ref(), p)?),
        None => None,
    };
    new.recent_emoji
        .retain(|e| (1..=MAX_EMOJI_BYTES).contains(&e.len()));
    new.recent_emoji.truncate(MAX_EMOJI);
    // Which languages there are, the interface knows. What cannot be the tag of one means that of the system.
    if new.language.len() > MAX_LANGUAGE
        || new
            .language
            .contains(|c: char| !c.is_ascii_alphanumeric() && c != '-')
    {
        new.language.clear();
    }
    Ok(new)
}

fn check_clients(clients: Vec<OAuthClient>) -> Result<Vec<OAuthClient>> {
    if clients.len() > MAX_CLIENTS {
        return Err(Error::invalid(
            "These are too many client ids. Remove those that are not needed.",
        ));
    }
    let clean = |text: &str| {
        let text = text.trim();
        let is_id =
            text.len() <= MAX_TEXT && !text.contains(|c: char| c.is_control() || c.is_whitespace());
        is_id.then(|| text.to_owned()).ok_or_else(|| {
            Error::invalid(
                "This is not a client id or secret. Copy it again from the page of the provider.",
            )
        })
    };
    let mut out = Vec::new();
    // Whoever empties the field wants it to be gone.
    for client in clients
        .into_iter()
        .filter(|c| !c.client_id.trim().is_empty())
    {
        if let OAuthProvider::Custom { issuer } = &client.provider {
            clean(issuer)?;
        }
        let client_id = clean(&client.client_id)?;
        let client_secret = client
            .client_secret
            .as_deref()
            .map(clean)
            .transpose()?
            .filter(|s| !s.is_empty());
        out.push(OAuthClient {
            client_id,
            client_secret,
            ..client
        });
    }
    Ok(out)
}

/// Also for a proxy that is only being tried. A password that does not come along is the one of `old`, if it
/// was entered for the same proxy.
pub(crate) fn check_proxy(
    old: Option<&ProxySettings>,
    mut new: ProxySettings,
) -> Result<ProxySettings> {
    new.host = new.host.trim().to_owned();
    new.username = new.username.filter(|name| !name.is_empty());
    if let Some(old) = old
        && new.password.is_none()
        && (new.kind, place(&new), &new.username) == (old.kind, place(old), &old.username)
    {
        return Ok(old.clone());
    }
    if new.host.is_empty() {
        return Err(Error::invalid("Enter the name or the address of the proxy"));
    }
    if new.port == 0 {
        return Err(Error::invalid(
            "Enter the port of the proxy, a number from 1 to 65535",
        ));
    }
    if new
        .username
        .as_ref()
        .is_some_and(|name| name.len() > MAX_TEXT)
    {
        return Err(Error::invalid("The user name for the proxy is too long"));
    }
    if new.username.is_none() {
        new.password = None;
    } else if new.password.is_none() {
        let known = old.filter(|o| o.password.is_some());
        // Never to a server that it was not entered for.
        new.password = known
            .filter(|o| place(o) == place(&new))
            .and_then(|o| o.password.clone());
        if new.password.is_none() {
            return Err(Error::invalid(match known {
                Some(_) => {
                    "Enter the password for this proxy. The one that is stored belongs to another."
                }
                None => "Enter the password for the proxy",
            }));
        }
    }
    open(&new)?;
    Ok(new)
}

/// The same way as the session does it, which tells whether it will work there.
fn open(p: &ProxySettings) -> Result<Proxy> {
    let proxy = Proxy::new(p.kind, &p.host, p.port)?;
    match (&p.username, &p.password) {
        (Some(name), Some(password)) => proxy.with_login(name, password.clone().into_inner()),
        _ => Ok(proxy),
    }
}

// ── Storing ──

/// Where things are kept. Apart from the store itself, so that tests can let every step fail.
trait Vault {
    /// Everything but the password of the proxy.
    async fn set_settings(&self, settings: Settings) -> Result<()>;
    async fn set_password(&self, password: Option<&Secret>) -> Result<()>;
}

impl Vault for Store {
    async fn set_settings(&self, settings: Settings) -> Result<()> {
        self.set_settings(settings).await
    }
    async fn set_password(&self, password: Option<&Secret>) -> Result<()> {
        match password {
            Some(p) => {
                self.set_secret(None, PROXY_PASSWORD, &p.clone().into_inner())
                    .await
            }
            None => self.delete_secret(None, PROXY_PASSWORD).await,
        }
    }
}

/// The password of the proxy, and the server that may have it.
#[derive(PartialEq)]
struct Login<'a> {
    place: (String, u16),
    password: &'a Secret,
}

fn login(s: &Settings) -> Option<Login<'_>> {
    let p = s.proxy.as_ref()?;
    Some(Login {
        place: place(p),
        password: p.password.as_ref()?,
    })
}

fn place(p: &ProxySettings) -> (String, u16) {
    (p.host.to_lowercase(), p.port)
}

/// Settings and password are stored one after the other, and the computer can fail in between. An old
/// password therefore goes before a new address comes, and a new password comes last. The worst that can
/// happen is that it has to be entered again, not that it goes to a server it was not meant for.
async fn store(vault: &impl Vault, old: &Settings, new: &Settings) -> Result<()> {
    let (before, after) = (login(old), login(new));
    if before
        .as_ref()
        .is_some_and(|b| after.as_ref().is_none_or(|a| a.place != b.place))
    {
        vault.set_password(None).await?;
    }
    let forward = async {
        vault.set_settings(new.clone()).await?;
        match &after {
            Some(login) if after != before => vault.set_password(Some(login.password)).await,
            _ => Ok(()),
        }
    };
    let Err(e) = forward.await else { return Ok(()) };
    let back = async {
        vault.set_settings(old.clone()).await?;
        vault
            .set_password(before.as_ref().map(|login| login.password))
            .await
    };
    if let Err(error) = back.await {
        tracing::warn!(%error, "the settings could not be put back");
    }
    Err(e)
}

// ── What follows ──

async fn follow(s: &Arc<Session>, old: &Settings, new: &Settings) {
    if (old.conversations, old.offline_days) != (new.conversations, new.offline_days) {
        s.timers.settings_changed();
    }
    if old.offline_days != new.offline_days {
        s.accounts().iter().for_each(|a| a.window_changed());
    }
    s.send(AppEvent::SettingsChanged);
    // The answer waits for this: when the user reads that it is saved, nothing goes the old way any more.
    if old.proxy != new.proxy
        && let Err(error) = s.reconnect().await
    {
        tracing::warn!(%error, "could not reconnect with the other proxy");
    }
}

#[cfg(test)]
mod tests;
