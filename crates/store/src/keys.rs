//! OpenPGP keys and S/MIME certificates.
//!
//! The store does not look inside: what it is told in [`Key`] is what it returns. Private parts get
//! the same second layer of encryption as passwords.
//!
//! Anybody can write the address of somebody else into their key. So nothing that speaks for a key does so
//! for the key alone: when it turned up, how, and that the user verified it belongs to the key together with
//! an address, see [`KeyName`].

use crate::Store;
use crate::db::{Commit, Lane};
use crate::fault::Res;
use pr_types::api::{Key, KeySource, KeyTrust};
use pr_types::{Error, Result, Timestamp};
use rusqlite::{Connection, OptionalExtension, Row, params};
use std::collections::{BTreeSet, HashMap};
use zeroize::Zeroizing;

/// Created with the others when the database is made.
pub(crate) const TABLES: &str = r"
CREATE TABLE key(
  id INTEGER PRIMARY KEY AUTOINCREMENT, -- in the order in which they turned up
  fingerprint TEXT NOT NULL UNIQUE,
  info TEXT NOT NULL,                -- JSON api::Key
  public BLOB NOT NULL,
  private BLOB,                      -- sealed
  part_ids TEXT NOT NULL             -- JSON array, see StoredKey::key_ids
) STRICT;
-- What is known about a key and one of its addresses together, see KeyName.
CREATE TABLE key_email(
  turn INTEGER PRIMARY KEY AUTOINCREMENT, -- in the order in which keys turned up for their addresses
  email TEXT NOT NULL,               -- lower case
  key_id INTEGER NOT NULL,
  origin INTEGER NOT NULL,           -- see Origin
  first_seen INTEGER NOT NULL,       -- when it turned up like that
  verified INTEGER NOT NULL,         -- 1: by the user, when the key had this address
  UNIQUE(email, key_id)
) STRICT;
CREATE INDEX key_email_key ON key_email(key_id);
-- What signatures call a key.
CREATE TABLE key_part(
  part_id TEXT NOT NULL,             -- of the key itself or of a subkey
  key_id INTEGER NOT NULL,
  PRIMARY KEY(part_id, key_id)
) STRICT, WITHOUT ROWID;
CREATE INDEX key_part_key ON key_part(key_id);

CREATE TABLE autocrypt(
  email TEXT PRIMARY KEY,            -- lower case
  state TEXT NOT NULL                -- the engine knows what it means
) STRICT, WITHOUT ROWID;
";

const COLUMNS: &str = "k.id, k.info, k.public, k.private IS NOT NULL, k.part_ids";
const NAME_COLUMNS: &str = "email, origin, first_seen, verified, turn";
const ADD_NAME: &str = "INSERT INTO key_email(email, origin, first_seen, verified, turn, key_id)
                        VALUES(?1, ?2, ?3, ?4, ?5, ?6)";
const BY_PART: &str = "SELECT key_id FROM key_part WHERE part_id = ?1";
/// Hexadecimal digits of a key id.
const ID_LEN: usize = 16;
/// Ids per key that are remembered. Nobody needs this many subkeys.
const MAX_IDS: usize = 200;

/// A key or certificate.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredKey {
    /// As the UI shows it. `private` says whether there is a private part.
    pub key: Key,
    /// The binary form without private parts. For S/MIME, with the certificates between it and the
    /// authority.
    pub public: Vec<u8>,
    /// Ids of an OpenPGP key and its subkeys, each 16 hexadecimal digits in lower case. Signatures
    /// name the one they were made with. Empty for certificates.
    pub key_ids: Vec<String>,
    /// One for each of [`Key::emails`].
    pub names: Vec<KeyName>,
}

/// What is known about a key and one of its addresses together. An address that the key gets later knows
/// nothing of what was known about the key before.
#[derive(Debug, Clone, PartialEq)]
pub struct KeyName {
    /// In lower case.
    pub email: String,
    pub origin: Origin,
    /// When it turned up for this address like that.
    pub first_seen: Timestamp,
    /// The user has verified the key, and it had this address then.
    pub verified: bool,
    /// Of several keys for one address, the one with the lowest number turned up first. The clock would not
    /// do for that: it can be wrong and be set back. The store gives these numbers.
    pub turn: i64,
}

/// How a key turned up for an address. What comes first counts for more.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Origin {
    /// The user made it or brought it here.
    User,
    /// It came from the address, or its provider publishes it.
    Owner,
    /// Somebody else says that it belongs to the address.
    Hearsay,
    /// Only the key says so, which does not count: nobody has sent it for this address.
    Itself,
}

impl Origin {
    fn from_number(n: i64) -> Self {
        match n {
            0 => Self::User,
            1 => Self::Owner,
            2 => Self::Hearsay,
            _ => Self::Itself,
        }
    }
    fn number(self) -> i64 {
        match self {
            Self::User => 0,
            Self::Owner => 1,
            Self::Hearsay => 2,
            Self::Itself => 3,
        }
    }
}

impl StoredKey {
    /// What is known about it for this address, which has to be in lower case.
    pub fn name(&self, email: &str) -> Option<&KeyName> {
        self.names.iter().find(|n| n.email == email)
    }
}

impl Store {
    /// Every key, the user's own first, then by address.
    pub async fn keys(&self) -> Result<Vec<StoredKey>> {
        self.read(Lane::Urgent, |c| {
            let mut names: HashMap<i64, Vec<KeyName>> = HashMap::new();
            let mut s = c.prepare_cached(&format!(
                "SELECT {NAME_COLUMNS}, key_id FROM key_email ORDER BY turn"
            ))?;
            let mut rows = s.query([])?;
            while let Some(r) = rows.next()? {
                names.entry(r.get(5)?).or_default().push(read_name(r)?);
            }
            let mut s = c.prepare_cached(&format!("SELECT {COLUMNS} FROM key k ORDER BY k.id"))?;
            let mut rows = s.query([])?;
            let mut out = Vec::new();
            while let Some(r) = rows.next()? {
                let (id, mut key) = read(r)?;
                key.names = names.remove(&id).unwrap_or_default();
                out.push(key);
            }
            out.sort_by_cached_key(|k| {
                (
                    !k.key.private,
                    k.key.emails.first().map(|e| e.to_lowercase()),
                )
            });
            Ok(out)
        })
        .await
    }

    /// The keys that name one of these addresses, once each. What that is worth for which address, and their
    /// order, is in [`StoredKey::names`].
    pub async fn keys_for(&self, emails: Vec<String>) -> Result<Vec<StoredKey>> {
        self.read(Lane::Urgent, move |c| {
            let mut ids = BTreeSet::new();
            let mut by_email = c.prepare_cached("SELECT key_id FROM key_email WHERE email = ?1")?;
            for e in emails {
                for id in by_email.query_map([e.to_lowercase()], |r| r.get::<_, i64>(0))? {
                    ids.insert(id?);
                }
            }
            load(c, ids)
        })
        .await
    }

    /// The keys that a signature may mean: those with this id or a subkey with it, or with this
    /// fingerprint. There can be several, because anybody can make a key with an id that is taken, so
    /// all of them have to be tried. In the order in which they turned up.
    pub async fn keys_by_id(&self, id: &str) -> Result<Vec<StoredKey>> {
        let name = plain_hex(id);
        self.read(Lane::Urgent, move |c| {
            let mut ids = BTreeSet::new();
            if let Some(id) = part_id(&name) {
                for key in c
                    .prepare_cached(BY_PART)?
                    .query_map([id], |r| r.get::<_, i64>(0))?
                {
                    ids.insert(key?);
                }
            }
            for spelled in [name.to_uppercase(), name] {
                ids.extend(find(c, &spelled)?.map(|(id, _)| id));
            }
            load(c, ids)
        })
        .await
    }

    /// One key. `NotFound` if it is not there.
    pub async fn key(&self, fingerprint: &str) -> Result<StoredKey> {
        let fingerprint = fingerprint.to_owned();
        self.read(Lane::Urgent, move |c| {
            find(c, &fingerprint)?
                .map(|(_, k)| k)
                .ok_or_else(|| unknown().into())
        })
        .await
    }

    /// Store a key, or a newer version of one. When it is there already, its private part stays, and trust
    /// and source only change for the better: `Own` is better than `Imported`, which is better than the
    /// rest, and what the user has said about it stands.
    ///
    /// The same holds for each address on its own. If the key has turned up for one in a better way than
    /// before, it is the last of those that did.
    ///
    /// Returns whether anything is different now.
    pub async fn save_key(
        &self,
        new: StoredKey,
        private: Option<Zeroizing<Vec<u8>>>,
    ) -> Result<bool> {
        let sealed = private
            .map(|p| self.inner.secrets.seal(&context(&new.key.fingerprint), &p))
            .transpose()?;
        self.write(Lane::Urgent, Commit::Durable, move |w| {
            let StoredKey { mut key, public, key_ids, names } = new;
            let key_ids = tidy_ids(&key_ids);
            let old = find(w.conn, &key.fingerprint)?;
            let known = old.as_ref().map(|(_, k)| &k.names[..]).unwrap_or_default();
            let names = together(known, names);
            let same_names = names.len() == known.len() && names.iter().all(|n| known.contains(n));
            key.private = sealed.is_some();
            if let Some((_, old)) = &old {
                key.private |= old.key.private;
                if old.key.trust != KeyTrust::Unverified {
                    key.trust = old.key.trust;
                }
                if rank(old.key.source) <= rank(key.source) {
                    key.source = old.key.source;
                }
                let same = old.key == key && old.public == public && old.key_ids == key_ids && same_names;
                if sealed.is_none() && same {
                    return Ok(false);
                }
            }
            let info = serde_json::to_string(&key)?;
            let parts = serde_json::to_string(&key_ids)?;
            let id = match old {
                Some((id, _)) => {
                    w.conn.execute(
                        "UPDATE key SET info = ?2, public = ?3, private = ifnull(?4, private), part_ids = ?5
                         WHERE id = ?1",
                        params![id, info, public, sealed, parts],
                    )?;
                    forget_names(w.conn, id)?;
                    id
                }
                None => {
                    w.conn.execute(
                        "INSERT INTO key(fingerprint, info, public, private, part_ids) VALUES(?1, ?2, ?3, ?4, ?5)",
                        params![key.fingerprint, info, public, sealed, parts],
                    )?;
                    w.conn.last_insert_rowid()
                }
            };
            for n in &names {
                // Without a number it gets the next one.
                let turn = (n.turn > 0).then_some(n.turn);
                let row = params![n.email, n.origin.number(), n.first_seen, n.verified, turn, id];
                w.conn.prepare_cached(ADD_NAME)?.execute(row)?;
            }
            for part in &key_ids {
                w.conn
                    .prepare_cached("INSERT INTO key_part(part_id, key_id) VALUES(?1, ?2)")?
                    .execute(params![part, id])?;
            }
            Ok(true)
        })
        .await
    }

    /// The private part of a key.
    pub async fn private_key(&self, fingerprint: &str) -> Result<Option<Zeroizing<Vec<u8>>>> {
        let name = fingerprint.to_owned();
        let sealed: Option<Vec<u8>> = self
            .read(Lane::Urgent, move |c| {
                Ok(
                    c.prepare_cached("SELECT private FROM key WHERE fingerprint = ?1")?
                        .query_row([name], |r| r.get(0))
                        .optional()?
                        .flatten(),
                )
            })
            .await?;
        sealed
            .map(|s| self.inner.secrets.open(&context(fingerprint), &s))
            .transpose()
    }

    /// What the user says about it. `Verified` is meant for the addresses it has now, and `Rejected` for
    /// all it ever gets.
    pub async fn set_key_trust(&self, fingerprint: &str, trust: KeyTrust) -> Result<()> {
        let fingerprint = fingerprint.to_owned();
        self.write(Lane::Urgent, Commit::Durable, move |w| {
            let Some((id, mut k)) = find(w.conn, &fingerprint)? else {
                return Err(unknown().into());
            };
            k.key.trust = trust;
            w.conn.execute(
                "UPDATE key SET info = ?2 WHERE id = ?1",
                params![id, serde_json::to_string(&k.key)?],
            )?;
            let verified = trust == KeyTrust::Verified;
            w.conn.execute(
                "UPDATE key_email SET verified = ?2 WHERE key_id = ?1",
                params![id, verified],
            )?;
            Ok(())
        })
        .await
    }

    /// Delete it, with its private part. Identities that sign with it do not any more.
    pub async fn delete_key(&self, fingerprint: &str) -> Result<()> {
        let fingerprint = fingerprint.to_owned();
        self.write(Lane::Urgent, Commit::Durable, move |w| {
            let Some((id, _)) = find(w.conn, &fingerprint)? else {
                return Ok(());
            };
            forget_names(w.conn, id)?;
            w.conn.execute("DELETE FROM key WHERE id = ?1", [id])?;
            w.conn.execute(
                "UPDATE identity SET pgp_key = NULL WHERE pgp_key = ?1",
                [&fingerprint],
            )?;
            w.conn.execute(
                "UPDATE identity SET smime_cert = NULL WHERE smime_cert = ?1",
                [&fingerprint],
            )?;
            Ok(())
        })
        .await
    }

    // ── Autocrypt ──

    /// What Autocrypt remembers about these addresses, in the same order, as text that only the
    /// engine understands.
    pub async fn autocrypt_peers(&self, emails: Vec<String>) -> Result<Vec<Option<String>>> {
        self.read(Lane::Urgent, move |c| {
            let mut s = c.prepare_cached("SELECT state FROM autocrypt WHERE email = ?1")?;
            let mut out = Vec::with_capacity(emails.len());
            for e in emails {
                out.push(s.query_row([e.to_lowercase()], |r| r.get(0)).optional()?);
            }
            Ok(out)
        })
        .await
    }

    /// Remember it.
    pub async fn set_autocrypt_peer(&self, email: &str, state: &str) -> Result<()> {
        let (email, state) = (email.to_lowercase(), state.to_owned());
        self.write(Lane::Normal, Commit::Grouped, move |w| {
            w.conn
                .prepare_cached(
                    "INSERT INTO autocrypt(email, state) VALUES(?1, ?2) ON CONFLICT DO UPDATE SET state = excluded.state",
                )?
                .execute([email, state])?;
            Ok(())
        })
        .await
    }
}

/// Sealed values open only for the key they were stored with.
fn context(fingerprint: &str) -> String {
    format!("key {fingerprint}")
}

fn unknown() -> Error {
    Error::not_found("This key no longer exists")
}

/// Lower is better.
fn rank(s: KeySource) -> u8 {
    match s {
        KeySource::Own => 0,
        KeySource::Imported => 1,
        KeySource::Autocrypt | KeySource::Wkd | KeySource::Message => 2,
    }
}

/// As a key id or a fingerprint is stored in the index, however it was written down.
fn plain_hex(id: &str) -> String {
    let id = id.trim();
    let id = id
        .strip_prefix("0x")
        .or_else(|| id.strip_prefix("0X"))
        .unwrap_or(id);
    // No fingerprint is longer. Whatever has other characters in it is found by nobody.
    id.chars()
        .filter(|c| !c.is_whitespace())
        .take(200)
        .collect::<String>()
        .to_lowercase()
}

/// The id that belongs to an id or a fingerprint: of version 4 the end, of the later ones the
/// beginning.
fn part_id(name: &str) -> Option<&str> {
    if !name.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    match name.len() {
        ID_LEN | 64 => name.get(..ID_LEN),
        40 => name.get(40 - ID_LEN..),
        _ => None,
    }
}

fn tidy_ids(ids: &[String]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let ids = ids
        .iter()
        .map(|id| plain_hex(id))
        .filter(|id| id.len() == ID_LEN && part_id(id).is_some());
    ids.filter(|id| seen.insert(id.clone()))
        .take(MAX_IDS)
        .collect()
}

/// What a key is found by, before it changes or goes.
fn forget_names(c: &Connection, id: i64) -> Res<()> {
    c.prepare_cached("DELETE FROM key_email WHERE key_id = ?1")?
        .execute([id])?;
    c.prepare_cached("DELETE FROM key_part WHERE key_id = ?1")?
        .execute([id])?;
    Ok(())
}

/// What is known about the addresses of a key after it has turned up again.
fn together(known: &[KeyName], new: Vec<KeyName>) -> Vec<KeyName> {
    let mut out: Vec<KeyName> = Vec::with_capacity(new.len());
    for mut name in new {
        name.email = name.email.to_lowercase();
        name.turn = 0;
        if out.iter().any(|n| n.email == name.email) {
            continue;
        }
        if let Some(old) = known.iter().find(|n| n.email == name.email) {
            name.verified |= old.verified;
            if old.origin <= name.origin {
                name = KeyName {
                    verified: name.verified,
                    ..old.clone()
                };
            }
        }
        out.push(name);
    }
    out
}

/// A key without its names, and its number.
fn read(r: &Row<'_>) -> Res<(i64, StoredKey)> {
    let mut key: Key = serde_json::from_str(&r.get::<_, String>(1)?)?;
    key.private = r.get(3)?;
    let key_ids = serde_json::from_str(&r.get::<_, String>(4)?)?;
    Ok((
        r.get(0)?,
        StoredKey {
            key,
            public: r.get(2)?,
            key_ids,
            names: Vec::new(),
        },
    ))
}

fn read_name(r: &Row<'_>) -> Res<KeyName> {
    Ok(KeyName {
        email: r.get(0)?,
        origin: Origin::from_number(r.get(1)?),
        first_seen: r.get(2)?,
        verified: r.get(3)?,
        turn: r.get(4)?,
    })
}

fn names(c: &Connection, id: i64) -> Res<Vec<KeyName>> {
    let mut s = c.prepare_cached(&format!(
        "SELECT {NAME_COLUMNS} FROM key_email WHERE key_id = ?1 ORDER BY turn"
    ))?;
    let mut rows = s.query([id])?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        out.push(read_name(r)?);
    }
    Ok(out)
}

fn load(c: &Connection, ids: BTreeSet<i64>) -> Res<Vec<StoredKey>> {
    let mut s = c.prepare_cached(&format!("SELECT {COLUMNS} FROM key k WHERE k.id = ?1"))?;
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        if let Some(r) = s.query([id])?.next()? {
            let (id, mut key) = read(r)?;
            key.names = names(c, id)?;
            out.push(key);
        }
    }
    Ok(out)
}

fn find(c: &Connection, fingerprint: &str) -> Res<Option<(i64, StoredKey)>> {
    let mut s = c.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM key k WHERE k.fingerprint = ?1"
    ))?;
    let mut rows = s.query([fingerprint])?;
    let Some(r) = rows.next()? else {
        return Ok(None);
    };
    let (id, mut key) = read(r)?;
    key.names = names(c, id)?;
    Ok(Some((id, key)))
}

#[cfg(test)]
mod tests {
    use super::Origin::*;
    use super::*;
    use crate::testing::{TempDir, block_on, open};
    use pr_types::ErrorKind;
    use pr_types::api::CryptoScheme;

    fn key(fingerprint: &str, emails: &[&str], source: KeySource) -> StoredKey {
        StoredKey {
            key: Key {
                scheme: CryptoScheme::OpenPgp,
                fingerprint: fingerprint.into(),
                user_ids: Vec::new(),
                emails: emails.iter().map(|&e| e.into()).collect(),
                private: false,
                created: 1,
                expires: None,
                revoked: false,
                algorithm: "Ed25519".into(),
                trust: KeyTrust::Unverified,
                source,
                issuer: None,
                issuer_trusted: None,
                in_use: false,
            },
            public: b"public".into(),
            key_ids: Vec::new(),
            names: emails
                .iter()
                .map(|e| {
                    name(
                        e,
                        if source == KeySource::Imported {
                            User
                        } else {
                            Owner
                        },
                    )
                })
                .collect(),
        }
    }

    fn name(email: &str, origin: Origin) -> KeyName {
        KeyName {
            email: email.into(),
            origin,
            first_seen: 10,
            verified: false,
            turn: 0,
        }
    }

    #[test]
    fn a_newer_version_does_not_undo_what_was_decided() {
        block_on(async {
            let dir = TempDir::new();
            let s = open(&dir).await;
            let first = key("AA", &["Ann@Example.com"], KeySource::Imported);
            assert!(s.save_key(first.clone(), None).await.unwrap());
            assert!(
                !s.save_key(first.clone(), None).await.unwrap(),
                "nothing new"
            );
            s.set_key_trust("AA", KeyTrust::Rejected).await.unwrap();

            // The same key arrives in a message, with a second address and a later date.
            let mut again = key(
                "AA",
                &["ann@example.com", "ann@example.net"],
                KeySource::Autocrypt,
            );
            again.public = b"more".into();
            again.key.trust = KeyTrust::Verified;
            for n in &mut again.names {
                n.first_seen = 20;
            }
            assert!(s.save_key(again.clone(), None).await.unwrap());
            assert!(!s.save_key(again, None).await.unwrap(), "nothing new");
            let k = s.key("AA").await.unwrap();
            assert_eq!(
                (k.key.trust, k.key.source),
                (KeyTrust::Rejected, KeySource::Imported)
            );
            assert_eq!(k.public, b"more");
            let since: Vec<_> = k
                .names
                .iter()
                .map(|n| (n.email.as_str(), n.origin, n.first_seen))
                .collect();
            assert_eq!(
                since,
                [
                    ("ann@example.com", User, 10),
                    ("ann@example.net", Owner, 20)
                ]
            );
            for e in ["ANN@example.com", "ann@example.net"] {
                assert_eq!(
                    s.keys_for(vec![e.into()]).await.unwrap(),
                    std::slice::from_ref(&k),
                    "{e}"
                );
            }
            // An address that a newer version does not name is not served any more.
            s.save_key(key("AA", &["ann@example.net"], KeySource::Autocrypt), None)
                .await
                .unwrap();
            assert!(
                s.keys_for(vec!["ann@example.com".into()])
                    .await
                    .unwrap()
                    .is_empty()
            );
        });
    }

    #[test]
    fn what_is_known_about_a_key_belongs_to_the_address_as_well() {
        block_on(async {
            let dir = TempDir::new();
            let s = open(&dir).await;
            let (me, ann) = ("mallory@example.net", "ann@example.com");
            let with = |names: &[(&str, Origin)]| {
                let emails: Vec<_> = names.iter().map(|n| n.0).collect();
                let names = names.iter().map(|n| name(n.0, n.1)).collect();
                StoredKey {
                    names,
                    ..key("AA", &emails, KeySource::Autocrypt)
                }
            };
            // In the order in which they turned up for the address, with what speaks for them.
            let known = async |email: &str| -> Vec<(String, Origin, bool)> {
                let mut all = s.keys_for(vec![email.into()]).await.unwrap();
                all.sort_by_key(|k| k.name(email).unwrap().turn);
                let of = |k: &StoredKey| {
                    let n = k.name(email).unwrap();
                    (k.key.fingerprint.clone(), n.origin, n.verified)
                };
                all.iter().map(of).collect()
            };
            s.save_key(with(&[(me, Owner)]), None).await.unwrap();
            s.set_key_trust("AA", KeyTrust::Verified).await.unwrap();
            s.save_key(key("BB", &[ann], KeySource::Autocrypt), None)
                .await
                .unwrap();
            // The verified key gets the address of somebody else.
            s.save_key(with(&[(me, Owner), (ann, Hearsay)]), None)
                .await
                .unwrap();
            let bb = ("BB".to_owned(), Owner, false);
            assert_eq!(
                known(ann).await,
                [bb.clone(), ("AA".into(), Hearsay, false)]
            );
            assert_eq!(known(me).await, [("AA".into(), Owner, true)]);
            // It does not get older by coming again, nor worse.
            s.save_key(with(&[(ann, Owner), (me, Itself)]), None)
                .await
                .unwrap();
            assert_eq!(known(ann).await, [bb.clone(), ("AA".into(), Owner, false)]);
            assert_eq!(known(me).await, [("AA".into(), Owner, true)]);
            assert!(
                !s.save_key(with(&[(ann, Hearsay), (me, Hearsay)]), None)
                    .await
                    .unwrap()
            );
            // Whoever comes along in a better way is behind those who did before.
            let mut cc = key("CC", &[ann], KeySource::Autocrypt);
            cc.names = vec![name(ann, Hearsay)];
            s.save_key(cc, None).await.unwrap();
            s.save_key(key("DD", &[ann], KeySource::Wkd), None)
                .await
                .unwrap();
            s.save_key(key("CC", &[ann], KeySource::Wkd), None)
                .await
                .unwrap();
            let order: Vec<_> = known(ann).await.into_iter().map(|k| k.0).collect();
            assert_eq!(order, ["BB", "AA", "DD", "CC"]);

            // The user decides about what they see.
            s.set_key_trust("AA", KeyTrust::Verified).await.unwrap();
            assert!(known(ann).await[1].2 && known(me).await[0].2);
            s.set_key_trust("AA", KeyTrust::Unverified).await.unwrap();
            assert!(!known(ann).await[1].2 && !known(me).await[0].2);
            let all = s.keys().await.unwrap();
            for k in &all {
                assert_eq!(
                    *k,
                    s.key(&k.key.fingerprint).await.unwrap(),
                    "all ways of reading give the same"
                );
            }
            assert_eq!(all.iter().map(|k| k.names.len()).sum::<usize>(), 5);
        });
    }

    #[test]
    fn signatures_find_the_keys_they_name() {
        block_on(async {
            let dir = TempDir::new();
            let s = open(&dir).await;
            // Version 4: the id is the end of the fingerprint. Version 6: the beginning.
            let four = "0123456789ABCDEF01234567FEDCBA9876543210";
            let six = "FEDCBA98765432100123456789ABCDEF0123456789ABCDEF0123456789ABCDEF";
            let mut ann = key(four, &["ann@example.com"], KeySource::Wkd);
            ann.key_ids = vec![
                "FEDCBA9876543210".into(),
                "00000000000000AA".into(),
                "00000000000000aa".into(),
                "x".into(),
            ];
            let mut bob = key(six, &["bob@example.com"], KeySource::Wkd);
            bob.key_ids = vec!["fedcba9876543210".into(), "00000000000000bb".into()];
            let certificate = key(&"C".repeat(64), &["c@example.com"], KeySource::Message);
            for k in [&ann, &bob, &certificate] {
                assert!(s.save_key(k.clone(), None).await.unwrap());
                assert!(!s.save_key(k.clone(), None).await.unwrap(), "nothing new");
            }
            let owners = async |id: &str| -> Vec<String> {
                s.keys_by_id(id)
                    .await
                    .unwrap()
                    .into_iter()
                    .map(|k| k.key.emails[0].clone())
                    .collect()
            };
            assert_eq!(
                s.key(four).await.unwrap().key_ids,
                ["fedcba9876543210", "00000000000000aa"]
            );
            // Anybody can make a key with an id that is taken.
            for id in [
                "FEDCBA9876543210",
                " 0xfedcba9876543210 ",
                four,
                &four.to_lowercase(),
                six,
            ] {
                assert_eq!(
                    owners(id).await,
                    ["ann@example.com", "bob@example.com"],
                    "{id}"
                );
            }
            let spaced = "0123 4567 89AB CDEF 0123  4567 FEDC BA98 7654 3210";
            assert_eq!(owners(spaced).await.len(), 2);
            // A subkey, by its id and by its fingerprint.
            assert_eq!(owners("00000000000000AA").await, ["ann@example.com"]);
            assert_eq!(
                owners(&format!("{}00000000000000AA", "1".repeat(24))).await,
                ["ann@example.com"]
            );
            assert_eq!(
                owners(&format!("00000000000000bb{}", "1".repeat(48))).await,
                ["bob@example.com"]
            );
            assert_eq!(owners(&"c".repeat(64)).await, ["c@example.com"]);
            for nothing in [
                "",
                "0x",
                "76543210",
                "zzzzzzzzzzzzzzzz",
                "ééééééééé",
                &"0".repeat(100_000),
            ] {
                assert!(owners(nothing).await.is_empty(), "{}", nothing.len());
            }

            // A newer version of a key has other subkeys.
            ann.key_ids = vec!["fedcba9876543210".into(), "00000000000000cc".into()];
            assert!(s.save_key(ann, None).await.unwrap());
            assert!(owners("00000000000000aa").await.is_empty());
            assert_eq!(owners("00000000000000cc").await, ["ann@example.com"]);
            s.delete_key(four).await.unwrap();
            assert!(owners("00000000000000cc").await.is_empty());
            assert_eq!(owners("fedcba9876543210").await, ["bob@example.com"]);

            let plan: Vec<String> = s
                .read(Lane::Normal, |c| {
                    let mut s = c.prepare(&format!("EXPLAIN QUERY PLAN {BY_PART}"))?;
                    Ok(s.query_map([""], |r| r.get(3))?
                        .collect::<rusqlite::Result<_>>()?)
                })
                .await
                .unwrap();
            assert!(plan.iter().all(|l| l.starts_with("SEARCH")), "{plan:?}");
        });
    }

    #[test]
    fn private_parts_are_sealed_and_stay() {
        block_on(async {
            let dir = TempDir::new();
            let s = open(&dir).await;
            let secret = || Zeroizing::new(b"very private".to_vec());
            s.save_key(
                key("AA", &["me@example.com"], KeySource::Own),
                Some(secret()),
            )
            .await
            .unwrap();
            s.save_key(key("BB", &["a@example.com"], KeySource::Wkd), None)
                .await
                .unwrap();
            s.save_key(key("AA", &["me@example.com"], KeySource::Message), None)
                .await
                .unwrap();
            let k = s.key("AA").await.unwrap();
            assert!(k.key.private && k.key.source == KeySource::Own);
            assert_eq!(
                &s.private_key("AA").await.unwrap().unwrap()[..],
                b"very private"
            );
            assert!(
                s.private_key("BB").await.unwrap().is_none()
                    && s.private_key("CC").await.unwrap().is_none()
            );
            assert_eq!(
                s.keys().await.unwrap()[0].key.fingerprint,
                "AA",
                "one's own come first"
            );
            let raw: Vec<u8> = s
                .read(Lane::Normal, |c| {
                    Ok(c.query_row("SELECT private FROM key WHERE id = 1", [], |r| r.get(0))?)
                })
                .await
                .unwrap();
            assert!(!raw.windows(4).any(|w| w == b"very"));
            // Moved to another key, it does not open.
            s.write(Lane::Normal, Commit::Grouped, |w| {
                w.conn.execute(
                    "UPDATE key SET private = (SELECT private FROM key WHERE id = 1) WHERE id = 2",
                    [],
                )?;
                Ok(())
            })
            .await
            .unwrap();
            assert_eq!(
                s.private_key("BB").await.unwrap_err().kind,
                ErrorKind::Crypto
            );
        });
    }

    #[test]
    fn deleting_a_key_leaves_nothing_behind() {
        block_on(async {
            let dir = TempDir::new();
            let s = open(&dir).await;
            let mut own = key("AA", &["me@example.com"], KeySource::Own);
            own.key_ids = vec!["00000000000000aa".into()];
            s.save_key(own, Some(Zeroizing::new(vec![1])))
                .await
                .unwrap();
            s.write(Lane::Normal, Commit::Grouped, |w| {
                w.conn.execute(
                    "INSERT INTO identity(account_id, name, email, signature_html, is_default, pgp_key, sign_by_default,
                                          encrypt_when_possible) VALUES(1, '', 'me@example.com', '', 1, 'AA', 1, 1)",
                    [],
                )?;
                Ok(())
            })
            .await
            .unwrap();
            s.delete_key("AA").await.unwrap();
            s.delete_key("AA").await.unwrap();
            assert_eq!(s.key("AA").await.unwrap_err().kind, ErrorKind::NotFound);
            let names: i64 = s
                .read(Lane::Normal, |c| {
                    let sql =
                        "SELECT (SELECT count(*) FROM key_email) + (SELECT count(*) FROM key_part)";
                    Ok(c.query_row(sql, [], |r| r.get(0))?)
                })
                .await
                .unwrap();
            assert_eq!(names, 0);
            assert!(
                s.keys_for(vec!["me@example.com".into()])
                    .await
                    .unwrap()
                    .is_empty()
            );
            let left: Option<String> = s
                .read(Lane::Normal, |c| {
                    Ok(c.query_row("SELECT pgp_key FROM identity", [], |r| r.get(0))?)
                })
                .await
                .unwrap();
            assert_eq!(left, None);
        });
    }

    #[test]
    fn autocrypt_state_is_found_by_address() {
        block_on(async {
            let dir = TempDir::new();
            let s = open(&dir).await;
            s.set_autocrypt_peer("Ann@Example.com", "1").await.unwrap();
            s.set_autocrypt_peer("ann@example.com", "2").await.unwrap();
            let found = s
                .autocrypt_peers(vec!["bob@example.com".into(), "ANN@example.com".into()])
                .await
                .unwrap();
            assert_eq!(found, [None, Some("2".into())]);
        });
    }
}
