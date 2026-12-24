//! Accounts, identities and secrets.

use crate::Store;
use crate::db::{Commit, Lane};
use crate::fault::Res;
use crate::text::one_line;
use crate::work::{Changes, Work, clamp};
use pr_types::api::{Account, CryptoScheme, Identity};
use pr_types::{
    AccountConfig, AccountId, CertificateProblem, Error, IdentityId, Incoming, Outgoing,
    ProviderCaps, Result,
};
use rusqlite::{Connection, OptionalExtension, params};
use secrecy::{ExposeSecret, SecretString};

/// An account to be created.
#[derive(Debug, Clone)]
pub struct NewAccount {
    /// Its address.
    pub email: String,
    /// What the user calls it. Empty: the address.
    pub name: String,
    /// The name others see, for the first identity.
    pub display_name: String,
    /// How to connect.
    pub config: AccountConfig,
    /// What the server can do.
    pub caps: ProviderCaps,
}

/// Changes to an account. `None` leaves a value as it is.
#[derive(Debug, Clone, Default)]
pub struct AccountSettings {
    /// See [`Account::name`].
    pub name: Option<String>,
    /// See [`Account::color`].
    pub color: Option<String>,
    /// See [`Account::enabled`].
    pub enabled: Option<bool>,
    /// New place among the accounts, counted from 0.
    pub position: Option<u32>,
    /// How to connect.
    pub config: Option<AccountConfig>,
    /// What the server can do.
    pub caps: Option<ProviderCaps>,
}

/// Given to accounts in turn. Distinguishable from each other, also with a colour vision
/// deficiency, and dark enough for white text.
const COLORS: &[&str] = &[
    "#1a73e8", "#c5221f", "#188038", "#9334e6", "#b06000", "#007b83", "#c2185b", "#5f6368",
];

/// Certificates that belong to a server of an account.
fn exceptions(c: &Connection, config: &AccountConfig) -> Res<Vec<CertificateProblem>> {
    let mut out = Vec::new();
    let mut s = c.prepare_cached(
        "SELECT problem FROM certificate WHERE host = ?1 AND port = ?2 ORDER BY sha256",
    )?;
    for (host, port) in servers(config) {
        let mut rows = s.query(params![host, port])?;
        while let Some(r) = rows.next()? {
            out.push(serde_json::from_str(&r.get::<_, String>(0)?)?);
        }
    }
    Ok(out)
}

/// Host and port of everything an account connects to, without repetition.
fn servers(config: &AccountConfig) -> Vec<(String, u16)> {
    let mut out = Vec::new();
    let mut add = |host: &str, port: u16| {
        let server = (host.to_lowercase(), port);
        if !out.contains(&server) {
            out.push(server);
        }
    };
    match &config.incoming {
        Incoming::Imap { server } | Incoming::Pop3 { server, .. } => add(&server.host, server.port),
        Incoming::Jmap {
            session_url: url, ..
        }
        | Incoming::Ews { url, .. } => {
            let (host, port) = server_of(url);
            add(host, port);
        }
        Incoming::Graph => {}
    }
    if let Outgoing::Smtp { server } = &config.outgoing {
        add(&server.host, server.port);
    }
    if let Some(server) = &config.sieve {
        add(&server.host, server.port);
    }
    out
}

/// "https://host:port/path"; IPv6 addresses are in brackets.
fn server_of(url: &str) -> (&str, u16) {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let authority = authority.rsplit('@').next().unwrap_or_default();
    match authority
        .rsplit_once(':')
        .filter(|(h, _)| !h.contains(':') || h.ends_with(']'))
    {
        Some((host, port)) => (host.trim_matches(['[', ']']), port.parse().unwrap_or(443)),
        None => (authority.trim_matches(['[', ']']), 443),
    }
}

/// Conversations deleted per transaction when an account is removed.
const CHUNK: u32 = crate::portion(200) as u32;

/// The [secret](Store::set_secret) of an account whose outgoing mail has a password of its own.
pub const SMTP_PASSWORD: &str = "smtp_password";

impl Store {
    /// All accounts, in the user's order.
    pub async fn accounts(&self) -> Result<Vec<Account>> {
        self.read(Lane::Urgent, |c| read_accounts(c, None)).await
    }

    /// One account.
    pub async fn account(&self, id: AccountId) -> Result<Account> {
        self.read(Lane::Urgent, move |c| one_account(c, id.0)).await
    }

    /// Create an account with one identity.
    pub async fn add_account(&self, new: NewAccount) -> Result<Account> {
        self.write(Lane::Urgent, Commit::Durable, move |w| {
            let email = one_line(&new.email, 500);
            let name = Some(one_line(&new.name, 200)).filter(|n| !n.is_empty()).unwrap_or_else(|| email.clone());
            let (count, position): (i64, i64) = w.conn.query_row(
                "SELECT count(*), ifnull(max(position) + 1, 0) FROM account WHERE removed = 0",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            // Prefer a colour that no other account has.
            let mut color = COLORS[count as usize % COLORS.len()];
            for c in COLORS {
                if !w.conn.prepare("SELECT 1 FROM account WHERE color = ?1 AND removed = 0")?.exists([c])? {
                    color = c;
                    break;
                }
            }
            w.conn.execute(
                "INSERT INTO account(email, name, color, config, caps, position) VALUES(?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    email,
                    name,
                    color,
                    serde_json::to_string(&new.config)?,
                    serde_json::to_string(&new.caps)?,
                    position
                ],
            )?;
            let id = w.conn.last_insert_rowid();
            w.boxes_changed();
            w.save_identity(&Identity {
                id: IdentityId(0),
                account_id: AccountId(id),
                name: new.display_name,
                email,
                reply_to: None,
                signature_html: String::new(),
                is_default: true,
                pgp_key: None,
                smime_cert: None,
                sign_by_default: false,
                encrypt_when_possible: false,
            })?;
            one_account(w.conn, id)
        })
        .await
    }

    /// Change an account.
    pub async fn update_account(&self, id: AccountId, s: AccountSettings) -> Result<Account> {
        self.write(Lane::Urgent, Commit::Durable, move |w| {
            let old = one_account(w.conn, id.0)?;
            let json = |v: Option<String>| v;
            w.conn.execute(
                "UPDATE account SET name = ifnull(?2, name), color = ifnull(?3, color), enabled = ifnull(?4, enabled),
                   config = ifnull(?5, config), caps = ifnull(?6, caps)
                 WHERE id = ?1",
                params![
                    id.0,
                    s.name.as_deref().map(|n| one_line(n, 200)).filter(|n| !n.is_empty()),
                    s.color.as_deref().map(|c| one_line(c, 50)),
                    s.enabled,
                    json(s.config.as_ref().map(serde_json::to_string).transpose()?),
                    json(s.caps.as_ref().map(serde_json::to_string).transpose()?),
                ],
            )?;
            if let Some(to) = s.position {
                let mut order: Vec<i64> =
                    read_accounts(w.conn, None)?.iter().map(|a| a.id.0).filter(|a| *a != id.0).collect();
                order.insert((to as usize).min(order.len()), id.0);
                w.put_in_order(&order)?;
            }
            w.boxes_changed();
            if s.caps.is_some_and(|c| c.multi_mailbox != old.caps.multi_mailbox) {
                // Decides whether copies in several folders are one message.
                let threads = w
                    .conn
                    .prepare("SELECT id FROM thread WHERE account_id = ?1")?
                    .query_map([id.0], |r| r.get(0))?
                    .collect::<rusqlite::Result<Vec<i64>>>()?;
                w.dirty.extend(threads);
                w.flush()?;
            }
            one_account(w.conn, id.0)
        })
        .await
    }

    /// Show the accounts in this order from now on. Ids that nobody knows are ignored, and accounts
    /// that are not mentioned follow behind the others, as they were. Returns whether that is a change.
    pub async fn reorder_accounts(&self, order: Vec<AccountId>) -> Result<bool> {
        self.write(Lane::Urgent, Commit::Durable, move |w| {
            let before: Vec<i64> = read_accounts(w.conn, None)?
                .iter()
                .map(|a| a.id.0)
                .collect();
            let mut after: Vec<i64> = Vec::with_capacity(before.len());
            for id in order.iter().map(|a| a.0).chain(before.iter().copied()) {
                if before.contains(&id) && !after.contains(&id) {
                    after.push(id);
                }
            }
            if after == before {
                return Ok(false);
            }
            w.put_in_order(&after)?;
            w.boxes_changed();
            Ok(true)
        })
        .await
    }

    /// Remove an account and all of its data from this device. It disappears at once; deleting
    /// everything takes a moment longer. If that is interrupted, [`Store::catch_up`] continues.
    pub async fn remove_account(&self, id: AccountId) -> Result<()> {
        self.write(Lane::Urgent, Commit::Durable, move |w| {
            w.conn.execute(
                "UPDATE account SET removed = 1, enabled = 0 WHERE id = ?1",
                [id.0],
            )?;
            for sql in [
                "DELETE FROM secret WHERE account_id = ?1",
                "DELETE FROM identity WHERE account_id = ?1",
                "DELETE FROM sync_scope WHERE account_id = ?1",
                "DELETE FROM op WHERE account_id = ?1",
                "DELETE FROM list_count WHERE account_id = ?1",
            ] {
                w.conn.execute(sql, [id.0])?;
            }
            crate::calendars::remove_of_account(w.conn, id)?;
            w.boxes_changed();
            Ok(())
        })
        .await?;
        self.finish_removal(id).await
    }

    pub(crate) async fn finish_removal(&self, id: AccountId) -> Result<()> {
        loop {
            let n = self
                .write(Lane::Normal, Commit::Alone, move |w| {
                    w.delete_threads(id.0, CHUNK)
                })
                .await?;
            if n == 0 {
                break;
            }
        }
        while self
            .write(Lane::Normal, Commit::Alone, move |w| {
                w.forget_drafts_of(id.0, i64::from(CHUNK))
            })
            .await?
            > 0
        {}
        while self
            .write(Lane::Normal, Commit::Alone, move |w| {
                w.forget_outbox_of(id.0, i64::from(CHUNK))
            })
            .await?
            > 0
        {}
        self.write(Lane::Normal, Commit::Grouped, move |w| {
            for sql in [
                "DELETE FROM mailbox WHERE account_id = ?1",
                "DELETE FROM list_count WHERE account_id = ?1",
                "DELETE FROM outbox_known WHERE account_id = ?1",
                "DELETE FROM note WHERE account_id = ?1",
                "DELETE FROM rule WHERE account_id = ?1",
            ] {
                w.conn.execute(sql, [id.0])?;
            }
            // An exception was made for this account, not for whoever adds one there next year.
            let servers_of = |sql: &str| -> Res<Vec<(String, u16)>> {
                let mut s = w.conn.prepare(sql)?;
                let configs = s
                    .query_map([id.0], |r| r.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                let mut out = Vec::new();
                for json in configs {
                    out.extend(servers(&serde_json::from_str(&json)?));
                }
                Ok(out)
            };
            let mut still_used = servers_of("SELECT config FROM account WHERE id <> ?1")?;
            for url in crate::calendars::addresses(w.conn)? {
                let (host, port) = server_of(&url);
                still_used.push((host.to_lowercase(), port));
            }
            for server in servers_of("SELECT config FROM account WHERE id = ?1")? {
                if !still_used.contains(&server) {
                    w.conn.execute(
                        "DELETE FROM certificate WHERE host = ?1 AND port = ?2",
                        params![server.0, server.1],
                    )?;
                    w.conn.execute(
                        "DELETE FROM server_key WHERE host = ?1 AND port = ?2",
                        params![server.0, server.1],
                    )?;
                }
            }
            w.conn
                .execute("DELETE FROM account WHERE id = ?1 AND removed = 1", [id.0])?;
            w.boxes_changed();
            Ok(())
        })
        .await
    }

    /// Create an identity (id 0), change one, or bring back a deleted one.
    pub async fn save_identity(&self, identity: Identity) -> Result<Identity> {
        self.write(Lane::Urgent, Commit::Durable, move |w| {
            w.save_identity(&identity)
        })
        .await
    }

    /// Enter a key into an identity, or take it out. Only if the identity still has the one in `before`,
    /// and nothing else about it changes: the user may be editing it at this moment. Returns whether that
    /// was done.
    pub async fn set_identity_key(
        &self,
        id: IdentityId,
        scheme: CryptoScheme,
        before: Option<String>,
        key: Option<String>,
    ) -> Result<bool> {
        let sql = match scheme {
            CryptoScheme::OpenPgp => {
                "UPDATE identity SET pgp_key = ?3 WHERE id = ?1 AND pgp_key IS ?2"
            }
            CryptoScheme::Smime => {
                "UPDATE identity SET smime_cert = ?3 WHERE id = ?1 AND smime_cert IS ?2"
            }
        };
        self.write(Lane::Urgent, Commit::Durable, move |w| {
            Ok(w.conn.execute(sql, params![id.0, before, key])? == 1)
        })
        .await
    }

    /// Delete an identity. Every account keeps at least one.
    pub async fn delete_identity(&self, id: IdentityId) -> Result<()> {
        self.write(Lane::Urgent, Commit::Durable, move |w| {
            let account: Option<i64> = w
                .conn
                .query_row("SELECT account_id FROM identity WHERE id = ?1", [id.0], |r| r.get(0))
                .optional()?;
            let Some(account) = account else { return Ok(()) };
            let count: i64 =
                w.conn.query_row("SELECT count(*) FROM identity WHERE account_id = ?1", [account], |r| r.get(0))?;
            if count < 2 {
                return Err(Error::invalid("An account needs at least one identity").into());
            }
            w.conn.execute("DELETE FROM identity WHERE id = ?1", [id.0])?;
            w.conn.execute(
                "UPDATE identity SET is_default = 1
                 WHERE id = (SELECT min(id) FROM identity WHERE account_id = ?1)
                   AND NOT EXISTS (SELECT 1 FROM identity WHERE account_id = ?1 AND is_default = 1)",
                [account],
            )?;
            w.boxes_changed_silently();
            Ok(())
        })
        .await
    }

    /// Store a password, token or private key. `account` is `None` for secrets that belong to no
    /// account.
    pub async fn set_secret(
        &self,
        account: Option<AccountId>,
        name: &str,
        value: &SecretString,
    ) -> Result<()> {
        let id = account.map_or(0, |a| a.0);
        let sealed = self
            .inner
            .secrets
            .seal(&context(id, name), value.expose_secret().as_bytes())?;
        let name = name.to_owned();
        self.write(Lane::Urgent, Commit::Durable, move |w| {
            let known = id == 0 || w.boxes()?.account(id).is_some();
            if !known {
                return Err(Error::not_found("This account no longer exists").into());
            }
            w.conn.execute(
                "INSERT OR REPLACE INTO secret(account_id, name, sealed) VALUES(?1, ?2, ?3)",
                params![id, name, sealed],
            )?;
            Ok(())
        })
        .await
    }

    /// A secret stored with [`Store::set_secret`].
    pub async fn secret(
        &self,
        account: Option<AccountId>,
        name: &str,
    ) -> Result<Option<SecretString>> {
        let id = account.map_or(0, |a| a.0);
        let key = name.to_owned();
        let sealed: Option<Vec<u8>> = self
            .read(Lane::Urgent, move |c| {
                Ok(c.prepare_cached(
                    "SELECT sealed FROM secret WHERE account_id = ?1 AND name = ?2",
                )?
                .query_row(params![id, key], |r| r.get(0))
                .optional()?)
            })
            .await?;
        let Some(sealed) = sealed else {
            return Ok(None);
        };
        let plain = self.inner.secrets.open(&context(id, name), &sealed)?;
        let text =
            std::str::from_utf8(&plain).map_err(|_| Error::crypto("A stored secret is damaged"))?;
        Ok(Some(SecretString::from(text)))
    }

    /// Forget a secret.
    pub async fn delete_secret(&self, account: Option<AccountId>, name: &str) -> Result<()> {
        let id = account.map_or(0, |a| a.0);
        let name = name.to_owned();
        self.write(Lane::Urgent, Commit::Durable, move |w| {
            w.conn.execute(
                "DELETE FROM secret WHERE account_id = ?1 AND name = ?2",
                params![id, name],
            )?;
            Ok(())
        })
        .await
    }
}

/// Whether there was a row with this id. Ids are never used twice, so it can be put back.
pub(crate) fn was_deleted(c: &Connection, table: &str, id: i64) -> Res<bool> {
    let used = c
        .prepare_cached("SELECT 1 FROM sqlite_sequence WHERE name = ?1 AND seq >= ?2 AND ?2 > 0")?
        .exists(params![table, id])?;
    let there = c
        .prepare(&format!("SELECT 1 FROM {table} WHERE id = ?1"))?
        .exists([id])?;
    Ok(used && !there)
}

fn context(account: i64, name: &str) -> String {
    format!("secret/{account}/{name}")
}

fn one_account(c: &Connection, id: i64) -> Res<Account> {
    Ok(read_accounts(c, Some(id))?
        .pop()
        .ok_or_else(|| Error::not_found("This account no longer exists"))?)
}

fn read_accounts(c: &Connection, only: Option<i64>) -> Res<Vec<Account>> {
    let mut out = Vec::new();
    let mut s = c.prepare_cached(
        "SELECT id, email, name, color, config, caps, enabled, position,
           EXISTS (SELECT 1 FROM secret s WHERE s.account_id = a.id AND s.name = ?2)
         FROM account a WHERE removed = 0 AND id = ifnull(?1, id) ORDER BY position, id",
    )?;
    let mut rows = s.query(params![only, SMTP_PASSWORD])?;
    while let Some(r) = rows.next()? {
        let id = AccountId(r.get(0)?);
        let config = serde_json::from_str(&r.get::<_, String>(4)?)?;
        out.push(Account {
            id,
            certificate_exceptions: exceptions(c, &config)?,
            only_here: only_here(c, id.0)?,
            email: r.get(1)?,
            name: r.get(2)?,
            color: r.get(3)?,
            config,
            caps: serde_json::from_str(&r.get::<_, String>(5)?)?,
            enabled: r.get(6)?,
            position: clamp(r.get(7)?),
            own_smtp_password: r.get(8)?,
            identities: read_identities(c, id.0)?,
        });
    }
    Ok(out)
}

/// What would be lost with the account.
fn only_here(c: &Connection, account: i64) -> Res<u32> {
    let n = c
        .prepare_cached(
            "SELECT (SELECT count(*) FROM message INDEXED BY message_unplaced
                     WHERE account_id = ?1 AND loose = 1 AND waiting IS NULL AND gone_at IS NULL)
                  + (SELECT count(*) FROM draft WHERE account_id = ?1 AND message_id IS NULL AND phase = 0)",
        )?
        .query_row([account], |r| r.get(0))?;
    Ok(clamp(n))
}

fn read_identities(c: &Connection, account: i64) -> Res<Vec<Identity>> {
    let rows = c
        .prepare_cached(
            "SELECT id, name, email, reply_to, signature_html, is_default, pgp_key, smime_cert, sign_by_default,
                    encrypt_when_possible
             FROM identity WHERE account_id = ?1 ORDER BY is_default DESC, id",
        )?
        .query_map([account], |r| {
            Ok(Identity {
                id: IdentityId(r.get(0)?),
                account_id: AccountId(account),
                name: r.get(1)?,
                email: r.get(2)?,
                reply_to: r.get(3)?,
                signature_html: r.get(4)?,
                is_default: r.get(5)?,
                pgp_key: r.get(6)?,
                smime_cert: r.get(7)?,
                sign_by_default: r.get(8)?,
                encrypt_when_possible: r.get(9)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

impl Work<'_> {
    /// `order` has to name every account.
    fn put_in_order(&mut self, order: &[i64]) -> Res<()> {
        let mut place = self
            .conn
            .prepare_cached("UPDATE account SET position = ?2 WHERE id = ?1")?;
        for (i, id) in order.iter().enumerate() {
            place.execute([*id, i as i64])?;
        }
        Ok(())
    }

    fn save_identity(&mut self, i: &Identity) -> Res<Identity> {
        let account = i.account_id.0;
        let others: Vec<Identity> = read_identities(self.conn, account)?
            .into_iter()
            .filter(|o| o.id != i.id)
            .collect();
        let known = self
            .conn
            .prepare("SELECT 1 FROM account WHERE id = ?1 AND removed = 0")?
            .exists([account])?;
        if !known {
            return Err(Error::not_found("This account no longer exists").into());
        }
        let is_default = i.is_default || others.iter().all(|o| !o.is_default);
        if is_default {
            self.conn.execute(
                "UPDATE identity SET is_default = 0 WHERE account_id = ?1",
                [account],
            )?;
        }
        let id = (i.id.0 != 0).then_some(i.id.0);
        // One that was deleted comes back, but nobody may take one away from another account.
        if let Some(id) = id
            && !self
                .conn
                .prepare("SELECT 1 FROM identity WHERE id = ?1 AND account_id = ?2")?
                .exists([id, account])?
            && !was_deleted(self.conn, "identity", id)?
        {
            return Err(Error::not_found("This identity no longer exists").into());
        }
        self.conn.execute(
            "INSERT OR REPLACE INTO identity(id, account_id, name, email, reply_to, signature_html, is_default, pgp_key,
               smime_cert, sign_by_default, encrypt_when_possible)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                id,
                account,
                one_line(&i.name, 500),
                one_line(&i.email, 500),
                i.reply_to,
                i.signature_html,
                is_default,
                i.pgp_key,
                i.smime_cert,
                i.sign_by_default,
                i.encrypt_when_possible,
            ],
        )?;
        let id = self.conn.last_insert_rowid();
        self.boxes_changed_silently();
        let saved = read_identities(self.conn, account)?
            .into_iter()
            .find(|s| s.id.0 == id);
        Ok(saved.ok_or_else(|| Error::internal("identity"))?)
    }

    /// Delete conversations of a removed account without keeping counters, which are gone already.
    fn delete_threads(&mut self, account: i64, limit: u32) -> Res<usize> {
        let threads = self
            .conn
            .prepare_cached("SELECT id FROM thread WHERE account_id = ?1 LIMIT ?2")?
            .query_map(params![account, limit], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<i64>>>()?;
        for t in &threads {
            let messages = self
                .conn
                .prepare_cached("SELECT id FROM message WHERE thread_id = ?1")?
                .query_map([t], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<i64>>>()?;
            for m in messages {
                self.purge(m)?;
            }
            for sql in [
                "DELETE FROM thread_mailbox WHERE thread_id = ?1",
                "DELETE FROM thread_ref WHERE thread_id = ?1",
                "DELETE FROM thread_alias WHERE thread_id = ?1",
                "DELETE FROM action_thread WHERE thread_id = ?1",
                "DELETE FROM thread WHERE id = ?1",
            ] {
                self.conn.prepare_cached(sql)?.execute([t])?;
            }
        }
        self.dirty.clear();
        self.changes = Changes::default();
        Ok(threads.len())
    }
}
