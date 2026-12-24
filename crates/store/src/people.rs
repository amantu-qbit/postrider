//! People: whom the user writes to, and what they decided about senders.
//!
//! A row exists for everybody the user has saved, has written to, or has made a decision about.
//! Whom they have written to with other programs, and long before this one, is known from the mail
//! in Sent. Mail that comes in never adds one: otherwise every newsletter would be a contact, and
//! "from people in the contacts" would mean everybody.
//!
//! `@example.com` stands for everybody there. A decision about an address goes before one about its
//! domain, so "no" is stored as well when the domain says "yes".

use crate::Store;
use crate::db::{Commit, Lane};
use crate::fault::Res;
use crate::roles::{category_from, category_number};
use crate::text::one_line;
use crate::words::{fold, is_dense};
use crate::work::clamp;
use pr_types::api::{Contact, ContactKind, ContactListReq, ContactPage, ImportRes, SenderEntry};
use pr_types::{Address, Category, ContactId, Error, Result, Timestamp};
use rusqlite::{Connection, OptionalExtension, Row, params};
use std::collections::{BTreeSet, VecDeque};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Added to what lists need of a contact.
pub(crate) const TABLES: &str = r"
ALTER TABLE contact ADD COLUMN written INTEGER NOT NULL DEFAULT 0; -- messages the user sent there
CREATE TABLE contact_word(
  word TEXT NOT NULL,                -- folded: parts of the name and of the address
  contact_id INTEGER NOT NULL,
  PRIMARY KEY(word, contact_id)
) STRICT, WITHOUT ROWID;
CREATE INDEX contact_word_contact ON contact_word(contact_id);
";

/// A decision about a sender. Anything else means that there is none.
const YES: i64 = 1;
const NO: i64 = 2;

const COLUMNS: &str = "c.id, c.name, c.email, c.frequency, c.last_contact, c.saved, c.allow_images, c.blocked, c.category, c.written";
/// Whether somebody is a contact, or only a sender about whom something was decided.
const IS_CONTACT: &str = "(c.saved = 1 OR c.written > 0)";

/// What is known about whoever sent a message.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sender {
    /// Their name in the contacts.
    pub name: Option<String>,
    /// The user has added them.
    pub saved: bool,
    /// The user has written to this address.
    pub written_to: bool,
    /// Their mail goes to Junk.
    pub blocked: bool,
    /// Pictures from the internet are loaded.
    pub allow_images: bool,
    /// The tab the user has put them into.
    pub category: Option<Category>,
}

/// Contacts that were deleted, in case the user changes their mind. The latest are at the end.
#[derive(Default)]
pub(crate) struct DeletedContacts(Mutex<VecDeque<Deleted>>);

/// What nobody but us knows about a contact.
#[derive(Clone)]
struct Deleted {
    email: String,
    written: i64,
    frequency: i64,
    last_contact: Option<Timestamp>,
}

/// Enough for whoever deletes one after the other.
const REMEMBERED: usize = 100;

impl DeletedContacts {
    fn all(&self) -> MutexGuard<'_, VecDeque<Deleted>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn add(&self, contact: Deleted) {
        let mut all = self.all();
        all.retain(|d| d.email != contact.email);
        all.push_back(contact);
        if all.len() > REMEMBERED {
            all.pop_front();
        }
    }
}

impl Store {
    // ── Senders ──

    /// What is known about these addresses, in the same order. One round to the database, however
    /// many there are.
    pub async fn senders(&self, emails: Vec<String>) -> Result<Vec<Sender>> {
        self.read(Lane::Urgent, move |c| {
            emails
                .iter()
                .map(|e| sender(c, &e.to_lowercase()))
                .collect()
        })
        .await
    }

    /// Everybody the user has made a decision about, by address.
    pub async fn sender_decisions(&self) -> Result<Vec<SenderEntry>> {
        self.read(Lane::Urgent, |c| {
            let mut s = c.prepare_cached(
                "SELECT email, blocked, allow_images FROM contact WHERE blocked <> 0 OR allow_images <> 0 ORDER BY email",
            )?;
            let all = s.query_map([], |r| {
                Ok(SenderEntry {
                    sender: r.get(0)?,
                    blocked: r.get::<_, i64>(1)? == YES,
                    allow_images: r.get::<_, i64>(2)? == YES,
                })
            })?;
            Ok(all.collect::<rusqlite::Result<_>>()?)
        })
        .await
    }

    /// Load pictures from this sender, or stop doing so.
    pub async fn allow_images(&self, sender: &str, allow: bool) -> Result<()> {
        self.decide(sender, "allow_images", allow).await
    }

    /// Block a sender, or stop doing so. What is there already stays where it is.
    pub async fn block_sender(&self, sender: &str, blocked: bool) -> Result<()> {
        self.decide(sender, "blocked", blocked).await
    }

    async fn decide(&self, sender: &str, column: &'static str, yes: bool) -> Result<()> {
        let sender = sender.trim().to_lowercase();
        let domain = domain_of(&sender).ok_or_else(|| Error::invalid("This is not an address"))?;
        self.write(Lane::Urgent, Commit::Durable, move |w| {
            let whole_domain: Option<i64> = if sender == domain {
                None
            } else {
                w.conn
                    .query_row(
                        &format!("SELECT {column} FROM contact WHERE email = ?1"),
                        [&domain],
                        |r| r.get(0),
                    )
                    .optional()?
            };
            let decision = match (yes, whole_domain) {
                (true, _) => YES,
                (false, Some(YES)) => NO,
                (false, _) => 0,
            };
            let id = row_for(w.conn, &sender)?;
            w.conn.execute(
                &format!("UPDATE contact SET {column} = ?2 WHERE id = ?1"),
                [id, decision],
            )?;
            sweep(w.conn, id)
        })
        .await
    }

    /// The user has sent a message to these people. They are collected as contacts.
    pub async fn wrote_to(&self, people: Vec<Address>, at: Timestamp) -> Result<()> {
        self.write(Lane::Normal, Commit::Grouped, move |w| {
            people.iter().try_for_each(|p| wrote_to(w.conn, p, at))
        })
        .await
    }

    /// These people have written. Counts for contacts only.
    pub async fn heard_from(&self, emails: Vec<String>, at: Timestamp) -> Result<()> {
        self.write(Lane::Normal, Commit::Grouped, move |w| {
            for e in emails {
                w.conn
                    .prepare_cached(&format!(
                        "UPDATE contact AS c SET frequency = frequency + 1, last_contact = max(ifnull(last_contact, 0), ?2)
                         WHERE email = ?1 AND {IS_CONTACT}"
                    ))?
                    .execute(params![e.to_lowercase(), at])?;
            }
            Ok(())
        })
        .await
    }

    /// Contacts whose name is this one, for noticing others who use it. Compared without regard to
    /// case, accents, punctuation and the order of the words.
    pub async fn people_named(&self, name: &str) -> Result<Vec<Address>> {
        let wanted: BTreeSet<String> = words(name).collect();
        self.read(Lane::Urgent, move |c| {
            // The longest word is the rarest.
            let Some(word) = wanted.iter().max_by_key(|w| w.len()) else {
                return Ok(Vec::new());
            };
            let mut s = c.prepare_cached(&format!(
                "SELECT c.name, c.email FROM contact_word w JOIN contact c ON c.id = w.contact_id
                 WHERE w.word = ?1 AND {IS_CONTACT} ORDER BY c.id"
            ))?;
            let mut rows = s.query([word])?;
            let mut out = Vec::new();
            while let Some(r) = rows.next()? {
                let name: String = r.get(0)?;
                if words(&name).collect::<BTreeSet<_>>() == wanted {
                    out.push(Address {
                        name: Some(name),
                        email: r.get(1)?,
                    });
                }
            }
            Ok(out)
        })
        .await
    }

    /// Domains of the contacts, for noticing others that look alike.
    pub async fn known_domains(&self) -> Result<Vec<String>> {
        self.read(Lane::Normal, |c| {
            let mut s = c.prepare_cached(&format!(
                "SELECT DISTINCT substr(email, instr(email, '@') + 1) FROM contact c WHERE {IS_CONTACT} ORDER BY 1"
            ))?;
            Ok(s.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
        })
        .await
    }

    // ── Contacts ──

    /// For an address field: by the beginning of any part of name or address, the most likely one
    /// first. Blocked people are left out.
    pub async fn suggest_people(&self, text: &str, limit: u32) -> Result<Vec<Contact>> {
        let (typed, now) = (fold(text.trim()), self.now());
        self.read(Lane::Urgent, move |c| {
            let mut found = search(c, &typed)?;
            found.retain(|(k, _)| !k.blocked);
            let mut ranked: Vec<_> = found
                .into_iter()
                .map(|(k, written)| (likely(&k, written, &typed, now), k))
                .collect();
            ranked.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.id.cmp(&b.1.id)));
            Ok(ranked
                .into_iter()
                .map(|(_, k)| k)
                .take(limit as usize)
                .collect())
        })
        .await
    }

    /// For the page of contacts: by name, those without one by address.
    pub async fn contacts(&self, req: ContactListReq) -> Result<ContactPage> {
        let typed = fold(req.text.trim());
        self.read(Lane::Urgent, move |c| {
            let mut found: Vec<Contact> = search(c, &typed)?.into_iter().map(|(k, _)| k).collect();
            found.retain(|k| match req.kind {
                ContactKind::All => true,
                ContactKind::Saved => k.saved,
                ContactKind::Blocked => k.blocked,
            });
            found.sort_by_cached_key(|k| {
                (
                    fold(if k.name.is_empty() { &k.email } else { &k.name }),
                    k.id,
                )
            });
            let total = u32::try_from(found.len()).unwrap_or(u32::MAX);
            let items = found
                .into_iter()
                .skip(req.offset as usize)
                .take(req.limit as usize)
                .collect();
            Ok(ContactPage { items, total })
        })
        .await
    }

    /// Create a contact (id 0) or change one. It counts as saved from now on. `Conflict` if another
    /// saved one has the address; one that was only collected is absorbed.
    ///
    /// Creating one that was deleted since the store was opened undoes that: it is known again how often
    /// they wrote to each other, and it is saved only if `contact` says so.
    pub async fn save_contact(&self, contact: Contact) -> Result<Contact> {
        let email =
            address(&contact.email).ok_or_else(|| Error::invalid("This is not an address"))?;
        let deleted = self
            .inner
            .deleted
            .all()
            .iter()
            .find(|d| d.email == email && contact.id.0 == 0)
            .cloned();
        let is_back = deleted.is_some();
        let address = email.clone();
        let saved = self.write(Lane::Urgent, Commit::Durable, move |w| {
            let other: Option<(i64, bool)> = w
                .conn
                .query_row("SELECT id, saved FROM contact WHERE email = ?1", [&email], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?;
            let id = contact.id.0;
            match other {
                Some((o, true)) if o != id => {
                    return Err(Error::conflict("There is a contact with this address already").into());
                }
                Some((o, false)) if o != id && id != 0 => {
                    w.conn.execute(
                        "UPDATE contact AS c SET frequency = c.frequency + o.frequency, written = c.written + o.written,
                                last_contact = nullif(max(ifnull(c.last_contact, 0), ifnull(o.last_contact, 0)), 0)
                         FROM contact o WHERE c.id = ?1 AND o.id = ?2",
                        [id, o],
                    )?;
                    delete(w.conn, o)?;
                }
                _ => {}
            }
            let id = if id == 0 { row_for(w.conn, &email)? } else { id };
            let decide = |yes: bool| if yes { YES } else { 0 };
            let n = w.conn.execute(
                "UPDATE contact SET email = ?2, name = ?3, saved = 1, category = ?4,
                        allow_images = CASE WHEN ?5 = 0 AND allow_images = 2 THEN 2 ELSE ?5 END,
                        blocked = CASE WHEN ?6 = 0 AND blocked = 2 THEN 2 ELSE ?6 END
                 WHERE id = ?1",
                params![
                    id,
                    email,
                    one_line(&contact.name, 200),
                    contact.category.map(category_number),
                    decide(contact.allow_images),
                    decide(contact.blocked),
                ],
            )?;
            if n == 0 {
                return Err(Error::not_found("This contact no longer exists").into());
            }
            if let Some(d) = deleted {
                // The user may have written to them again since.
                w.conn.execute(
                    "UPDATE contact SET saved = ?2, written = written + ?3, frequency = frequency + ?4,
                            last_contact = nullif(max(ifnull(last_contact, 0), ifnull(?5, 0)), 0)
                     WHERE id = ?1",
                    params![id, contact.saved, d.written, d.frequency, d.last_contact],
                )?;
            }
            index(w.conn, id)?;
            one(w.conn, id)
        });
        let saved = saved.await?;
        if is_back {
            self.inner.deleted.all().retain(|d| d.email != address);
        }
        Ok(saved)
    }

    /// Delete a contact. What was decided about them as a sender stays: whoever is blocked must not
    /// get through because the address book was tidied. To undo it, see [`Store::save_contact`].
    pub async fn delete_contact(&self, id: ContactId) -> Result<()> {
        let deleted = self.write(Lane::Urgent, Commit::Durable, move |w| {
            let deleted = w
                .conn
                .query_row(
                    &format!("SELECT email, written, frequency, last_contact FROM contact c WHERE id = ?1 AND {IS_CONTACT}"),
                    [id.0],
                    |r| {
                        Ok(Deleted { email: r.get(0)?, written: r.get(1)?, frequency: r.get(2)?, last_contact: r.get(3)? })
                    },
                )
                .optional()?;
            w.conn.execute(
                "UPDATE contact SET saved = 0, written = 0, frequency = 0, last_contact = NULL, name = '' WHERE id = ?1",
                [id.0],
            )?;
            index(w.conn, id.0)?;
            sweep(w.conn, id.0)?;
            Ok(deleted)
        });
        if let Some(deleted) = deleted.await? {
            self.inner.deleted.add(deleted);
        }
        Ok(())
    }

    /// Save many. Whoever is saved already keeps the name.
    pub async fn import_contacts(&self, people: Vec<Address>) -> Result<ImportRes> {
        let mut out = ImportRes {
            imported: 0,
            skipped: 0,
        };
        let mut people = people.into_iter();
        loop {
            let some: Vec<_> = people.by_ref().take(500).collect();
            if some.is_empty() {
                return Ok(out);
            }
            let (yes, no) = self
                .write(Lane::Normal, Commit::Alone, move |w| {
                    let (mut yes, mut no) = (0, 0);
                    for p in some {
                        let Some(email) = address(&p.email) else {
                            no += 1;
                            continue;
                        };
                        let id = row_for(w.conn, &email)?;
                        let new = w
                            .conn
                            .prepare_cached(
                                "UPDATE contact SET saved = 1, name = CASE WHEN ?2 = '' THEN name ELSE ?2 END
                                 WHERE id = ?1 AND saved = 0",
                            )?
                            .execute(params![id, name_of(&p)])?;
                        if new > 0 { yes += 1 } else { no += 1 }
                        index(w.conn, id)?;
                    }
                    Ok((yes, no))
                })
                .await?;
            out.imported += yes;
            out.skipped += no;
        }
    }
}

/// `a@b` in lower case.
fn address(email: &str) -> Option<String> {
    let email = email.trim().to_lowercase();
    let (local, domain) = email.rsplit_once('@')?;
    let good = !local.is_empty()
        && !domain.is_empty()
        && !email.chars().any(|c| c.is_whitespace() || c.is_control());
    good.then_some(email)
}

/// `@b` for `a@b` and for `@b`.
fn domain_of(sender: &str) -> Option<String> {
    let at = sender.rfind('@')?;
    let domain = &sender[at..];
    (domain.len() > 1 && !sender.chars().any(|c| c.is_whitespace() || c.is_control()))
        .then(|| domain.to_owned())
}

/// The user has sent something to this person.
pub(crate) fn wrote_to(c: &Connection, p: &Address, at: Timestamp) -> Res<()> {
    let Some(email) = address(&p.email) else {
        return Ok(());
    };
    // Of thousands of sent messages most went to people who are known by then, and nothing changes
    // about how they are found.
    let known = c
        .prepare_cached(&format!(
            "UPDATE contact AS c SET written = written + 1, frequency = frequency + 1,
                    last_contact = max(ifnull(last_contact, 0), ?2)
             WHERE email = ?1 AND {IS_CONTACT} AND (name <> '' OR ?3 = '')"
        ))?
        .execute(params![email, at, name_of(p)])?;
    if known > 0 {
        return Ok(());
    }
    let id = row_for(c, &email)?;
    c.prepare_cached(
        "UPDATE contact SET written = written + 1, frequency = frequency + 1,
                last_contact = max(ifnull(last_contact, 0), ?2),
                name = CASE WHEN name = '' THEN ?3 ELSE name END
         WHERE id = ?1",
    )?
    .execute(params![id, at, name_of(p)])?;
    index(c, id)
}

/// This was sent from another device, with another program, or before there was this one.
pub(crate) fn was_sent_to<'a>(
    c: &Connection,
    all: impl IntoIterator<Item = &'a Address>,
    at: Timestamp,
) -> Res<()> {
    /// Somebody who writes to more people at once does not know them all.
    const MOST: usize = 100;
    let mut seen = BTreeSet::new();
    let all = all
        .into_iter()
        .filter(|p| seen.insert(p.email.to_lowercase()));
    all.take(MOST).try_for_each(|p| wrote_to(c, p, at))
}

/// The name, unless it only repeats the address.
fn name_of(a: &Address) -> String {
    let name = one_line(a.name.as_deref().unwrap_or_default(), 200);
    if name.contains('@') {
        String::new()
    } else {
        name
    }
}

fn words(s: &str) -> impl Iterator<Item = String> {
    let mut all = Vec::new();
    for word in fold(s)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
    {
        // `王小明` is found by `小明` as well: nobody can see where the given name begins.
        let starts = word
            .char_indices()
            .filter(|(at, c)| *at == 0 || is_dense(*c));
        all.extend(starts.map(|(at, _)| word[at..].to_owned()));
    }
    all.into_iter()
}

/// The row for an address, made if there is none.
pub(crate) fn row_for(c: &Connection, email: &str) -> Res<i64> {
    c.prepare_cached("INSERT INTO contact(email, name) VALUES(?1, '') ON CONFLICT DO NOTHING")?
        .execute([email])?;
    Ok(c.prepare_cached("SELECT id FROM contact WHERE email = ?1")?
        .query_row([email], |r| r.get(0))?)
}

fn delete(c: &Connection, id: i64) -> Res<()> {
    c.execute("DELETE FROM contact_word WHERE contact_id = ?1", [id])?;
    c.execute("DELETE FROM contact WHERE id = ?1", [id])?;
    Ok(())
}

/// Delete a row that says nothing any more.
pub(crate) fn sweep(c: &Connection, id: i64) -> Res<()> {
    let nothing = c
        .prepare_cached(&format!(
            "SELECT 1 FROM contact c WHERE id = ?1 AND NOT {IS_CONTACT}
             AND blocked = 0 AND allow_images = 0 AND category IS NULL"
        ))?
        .exists([id])?;
    if nothing { delete(c, id) } else { Ok(()) }
}

/// Bring the words up to date by which a contact is found.
fn index(c: &Connection, id: i64) -> Res<()> {
    c.prepare_cached("DELETE FROM contact_word WHERE contact_id = ?1")?
        .execute([id])?;
    let found: Option<(String, String)> = c
        .prepare_cached(&format!(
            "SELECT name, email FROM contact c WHERE id = ?1 AND {IS_CONTACT}"
        ))?
        .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let Some((name, email)) = found else {
        return Ok(());
    };
    let mut all: BTreeSet<String> = words(&name).chain(words(&email)).collect();
    all.insert(fold(&email));
    for w in all {
        c.prepare_cached("INSERT INTO contact_word(word, contact_id) VALUES(?1, ?2)")?
            .execute(params![w, id])?;
    }
    Ok(())
}

fn contact(r: &Row<'_>) -> rusqlite::Result<(Contact, u32)> {
    Ok((
        Contact {
            id: ContactId(r.get(0)?),
            name: r.get(1)?,
            email: r.get(2)?,
            frequency: clamp(r.get(3)?),
            last_contact: r.get(4)?,
            saved: r.get(5)?,
            allow_images: r.get::<_, i64>(6)? == YES,
            blocked: r.get::<_, i64>(7)? == YES,
            category: r.get::<_, Option<i64>>(8)?.map(category_from),
        },
        clamp(r.get(9)?),
    ))
}

fn one(c: &Connection, id: i64) -> Res<Contact> {
    Ok(c.query_row(
        &format!("SELECT {COLUMNS} FROM contact c WHERE c.id = ?1"),
        [id],
        contact,
    )?
    .0)
}

/// Contacts for which every typed word is the beginning of one of theirs.
fn search(c: &Connection, typed: &str) -> Res<Vec<(Contact, u32)>> {
    let mut parts: Vec<&str> = typed
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|w| !w.is_empty())
        .collect();
    // The longest one leaves the fewest to look at.
    parts.sort_by_key(|p| std::cmp::Reverse(p.len()));
    let Some((first, others)) = parts.split_first() else {
        let mut s = c.prepare_cached(&format!(
            "SELECT {COLUMNS} FROM contact c WHERE {IS_CONTACT}"
        ))?;
        return Ok(s.query_map([], contact)?.collect::<rusqlite::Result<_>>()?);
    };
    // Dots and hyphens inside a typed word: "anna-lena" is two words in the index.
    let start = first
        .split(|c: char| !c.is_alphanumeric())
        .find(|w| !w.is_empty())
        .unwrap_or(first);
    let start = if first.contains('@') { first } else { start };
    let mut s = c.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM contact c
         WHERE c.id IN (SELECT contact_id FROM contact_word WHERE word >= ?1 AND word < ?1 || char(1114111))"
    ))?;
    let mut out = Vec::new();
    for found in s.query_map([start], contact)? {
        let (k, written) = found?;
        let (name, email) = (fold(&k.name), &k.email);
        let has = |p: &str| {
            let begins = |s: &str| {
                let start = |i: usize| {
                    s[..i]
                        .chars()
                        .next_back()
                        .is_none_or(|c| !c.is_alphanumeric())
                };
                s.match_indices(p)
                    .any(|(i, _)| p.starts_with(is_dense) || start(i))
            };
            begins(&name) || begins(email)
        };
        if has(first) && others.iter().all(|p| has(p)) {
            out.push((k, written));
        }
    }
    Ok(out)
}

/// How likely it is that this is who the user means.
fn likely(k: &Contact, written: u32, typed: &str, now: Timestamp) -> f64 {
    let received = k.frequency.saturating_sub(written);
    // Ten answers from somebody are not worth one message to them.
    let often = (1.0 + 4.0 * f64::from(written) + f64::from(received.min(40)) / 10.0).ln();
    let days = k
        .last_contact
        .map_or(3650, |t| now.saturating_sub(t).max(0) / 86400);
    // Halved every two months.
    #[expect(clippy::cast_precision_loss, reason = "a number of days")]
    let lately = 3.0 * 0.5f64.powf(days as f64 / 60.0);
    let begins = fold(&k.name).starts_with(typed) || k.email.starts_with(typed);
    often + lately + if k.saved { 1.0 } else { 0.0 } + if begins { 0.5 } else { 0.0 }
}

pub(crate) fn sender(c: &Connection, email: &str) -> Res<Sender> {
    let row = |key: &str| -> Res<Option<(Contact, i64, i64, u32)>> {
        Ok(c.prepare_cached(&format!(
            "SELECT {COLUMNS} FROM contact c WHERE c.email = ?1"
        ))?
        .query_row([key], |r| {
            let (k, written) = contact(r)?;
            Ok((k, r.get(6)?, r.get(7)?, written))
        })
        .optional()?)
    };
    let own = row(email)?;
    let domain = match domain_of(email) {
        Some(d) => row(&d)?,
        None => None,
    };
    // The address first, if anything was decided about it.
    let decided =
        |own: Option<i64>, domain: Option<i64>| own.filter(|v| *v != 0).or(domain) == Some(YES);
    Ok(Sender {
        allow_images: decided(own.as_ref().map(|o| o.1), domain.as_ref().map(|d| d.1)),
        blocked: decided(own.as_ref().map(|o| o.2), domain.as_ref().map(|d| d.2)),
        category: own
            .as_ref()
            .and_then(|o| o.0.category)
            .or(domain.and_then(|d| d.0.category)),
        written_to: own.as_ref().is_some_and(|o| o.3 > 0),
        saved: own.as_ref().is_some_and(|o| o.0.saved),
        name: own.map(|o| o.0.name).filter(|n| !n.is_empty()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{TempDir, block_on, open};
    use pr_types::ErrorKind;

    const DAY: Timestamp = 86400;

    fn a(name: &str, email: &str) -> Address {
        Address {
            name: (!name.is_empty()).then(|| name.into()),
            email: email.into(),
        }
    }
    fn new(name: &str, email: &str) -> Contact {
        Contact {
            id: ContactId(0),
            name: name.into(),
            email: email.into(),
            frequency: 0,
            last_contact: None,
            saved: false,
            allow_images: false,
            blocked: false,
            category: None,
        }
    }
    async fn suggested(s: &Store, text: &str) -> Vec<String> {
        s.suggest_people(text, 10)
            .await
            .unwrap()
            .into_iter()
            .map(|c| c.email)
            .collect()
    }
    async fn known(s: &Store, email: &str) -> Sender {
        s.senders(vec![email.into()]).await.unwrap().remove(0)
    }

    #[test]
    fn names_without_spaces_are_found_by_any_part() {
        block_on(async {
            let dir = TempDir::new();
            let s = open(&dir).await;
            s.wrote_to(
                vec![
                    a("王小明", "wang@example.com"),
                    a("김 민준", "kim@example.com"),
                ],
                s.now(),
            )
            .await
            .unwrap();
            for typed in ["王", "王小", "小明", "明", "wang 小"] {
                assert_eq!(suggested(&s, typed).await, ["wang@example.com"], "{typed}");
            }
            assert_eq!(suggested(&s, "준").await, ["kim@example.com"]);
            assert_eq!(suggested(&s, "明小").await, [""; 0]);
            assert_eq!(
                suggested(&s, "ang").await,
                [""; 0],
                "other words begin at their beginning"
            );
        });
    }

    #[test]
    fn people_are_found_by_any_part_and_the_likely_one_comes_first() {
        block_on(async {
            let dir = TempDir::new();
            let s = open(&dir).await;
            let now = s.now();
            s.wrote_to(
                vec![
                    a("Anna-Lena Müller", "al.mueller@Example.com"),
                    a("Zoë Quinn", "zoe@quinn.example"),
                ],
                now,
            )
            .await
            .unwrap();
            s.wrote_to(vec![a("Anna Old", "anna@old.example")], now - 700 * DAY)
                .await
                .unwrap();
            for _ in 0..200 {
                s.heard_from(
                    vec!["anna@old.example".into(), "news@shop.example".into()],
                    now,
                )
                .await
                .unwrap();
            }
            for typed in [
                "mul",
                "MÜL",
                "al.m",
                "example.com",
                "lena",
                "anna-le",
                "lena mü",
                "al.mueller@ex",
                "mu ann",
            ] {
                assert_eq!(
                    suggested(&s, typed).await,
                    ["al.mueller@example.com"],
                    "{typed}"
                );
            }
            assert_eq!(suggested(&s, "zoe").await, ["zoe@quinn.example"]);
            assert_eq!(suggested(&s, "zoe x").await, [""; 0]);
            assert_eq!(
                suggested(&s, "news").await,
                [""; 0],
                "a newsletter is not a contact"
            );
            // Nobody becomes a contact by writing often, nor more likely than whom the user writes to.
            for _ in 0..3 {
                s.wrote_to(vec![a("", "al.mueller@example.com")], now)
                    .await
                    .unwrap();
            }
            assert_eq!(
                suggested(&s, "ann").await,
                ["al.mueller@example.com", "anna@old.example"]
            );
            s.block_sender("al.mueller@example.com", true)
                .await
                .unwrap();
            assert_eq!(suggested(&s, "ann").await, ["anna@old.example"]);
            // Characters that mean something elsewhere mean nothing here.
            for odd in [
                "%",
                "_",
                "'",
                "\"",
                "*",
                "(",
                "\u{10ffff}",
                "@",
                ".",
                "-",
                "😀",
            ] {
                suggested(&s, odd).await;
            }
        });
    }

    #[test]
    fn a_decision_about_an_address_goes_before_one_about_its_domain() {
        block_on(async {
            let dir = TempDir::new();
            let s = open(&dir).await;
            assert_eq!(known(&s, "a@b.example").await, Sender::default());
            s.allow_images("@B.example", true).await.unwrap();
            s.block_sender("@b.example", true).await.unwrap();
            assert!(
                known(&s, "A@b.example").await.allow_images
                    && known(&s, "a@b.example").await.blocked
            );
            assert!(
                !known(&s, "a@sub.b.example").await.blocked,
                "another domain"
            );
            s.block_sender("a@b.example", false).await.unwrap();
            assert!(
                !known(&s, "a@b.example").await.blocked && known(&s, "c@b.example").await.blocked
            );
            assert!(known(&s, "a@b.example").await.allow_images);
            assert_eq!(s.sender_decisions().await.unwrap().len(), 2);
            s.block_sender("@b.example", false).await.unwrap();
            s.allow_images("@b.example", false).await.unwrap();
            assert!(!known(&s, "c@b.example").await.blocked);
            // Taking the last decision back leaves no trace.
            s.block_sender("x@y.example", true).await.unwrap();
            s.block_sender("x@y.example", false).await.unwrap();
            assert!(
                !s.sender_decisions()
                    .await
                    .unwrap()
                    .iter()
                    .any(|e| e.sender.contains("y.example"))
            );
            for bad in ["", "@", "b.example", "a b@c.example"] {
                assert_eq!(
                    s.block_sender(bad, true).await.unwrap_err().kind,
                    ErrorKind::Invalid,
                    "{bad:?}"
                );
            }
        });
    }

    async fn page(
        s: &Store,
        text: &str,
        kind: ContactKind,
        offset: u32,
        limit: u32,
    ) -> ContactPage {
        s.contacts(ContactListReq {
            text: text.into(),
            kind,
            offset,
            limit,
        })
        .await
        .unwrap()
    }

    #[test]
    fn contacts_can_be_saved_changed_and_deleted() {
        block_on(async {
            let dir = TempDir::new();
            let s = open(&dir).await;
            let now = s.now();
            s.wrote_to(
                vec![
                    a("Collected", "ann@example.com"),
                    a("Bob", "bob@example.com"),
                ],
                now,
            )
            .await
            .unwrap();
            // Saving somebody who was collected keeps what is known.
            let ann = s
                .save_contact(new("Ann", " Ann@Example.com"))
                .await
                .unwrap();
            assert_eq!(
                (ann.name.as_str(), ann.frequency, ann.saved),
                ("Ann", 1, true)
            );
            assert_eq!(
                s.save_contact(new("Ann", "ann@example.com"))
                    .await
                    .unwrap_err()
                    .kind,
                ErrorKind::Conflict
            );
            // Another address, which had been collected on its own: both histories are one now.
            let both = s
                .save_contact(Contact {
                    email: "bob@example.com".into(),
                    ..ann.clone()
                })
                .await
                .unwrap();
            assert_eq!((both.id, both.frequency), (ann.id, 2));
            assert_eq!(
                page(&s, "", ContactKind::All, 0, 10).await.items,
                std::slice::from_ref(&both)
            );
            assert_eq!(page(&s, "ann@", ContactKind::All, 0, 10).await.items, []);
            assert_eq!(page(&s, "", ContactKind::Blocked, 0, 10).await.total, 0);
            s.block_sender("bob@example.com", true).await.unwrap();
            assert_eq!(
                page(&s, "", ContactKind::Blocked, 0, 10).await.items[0].id,
                both.id
            );
            s.delete_contact(both.id).await.unwrap();
            assert_eq!(page(&s, "", ContactKind::All, 0, 10).await.items, []);
            assert!(known(&s, "bob@example.com").await.blocked, "still blocked");
            assert_eq!(
                s.save_contact(Contact {
                    id: ContactId(99),
                    ..new("x", "x@y.example")
                })
                .await
                .unwrap_err()
                .kind,
                ErrorKind::NotFound
            );
            for bad in ["", "x", "@y.example", "x@", "x y@z.example"] {
                assert_eq!(
                    s.save_contact(new("x", bad)).await.unwrap_err().kind,
                    ErrorKind::Invalid,
                    "{bad:?}"
                );
            }
        });
    }

    #[test]
    fn a_deleted_contact_comes_back_as_it_was() {
        block_on(async {
            let dir = TempDir::new();
            let s = open(&dir).await;
            let now = s.now();
            // One was collected, the other one saved as well.
            for at in [now - 100, now] {
                s.wrote_to(
                    vec![a("Ann", "ann@example.com"), a("Bob", "bob@example.com")],
                    at,
                )
                .await
                .unwrap();
            }
            s.heard_from(vec!["bob@example.com".into()], now + 50)
                .await
                .unwrap();
            let bob = page(&s, "bob", ContactKind::All, 0, 10)
                .await
                .items
                .remove(0);
            s.save_contact(Contact {
                name: "Bobby".into(),
                ..bob
            })
            .await
            .unwrap();
            let before = page(&s, "", ContactKind::All, 0, 10).await.items;
            assert_eq!(
                before
                    .iter()
                    .map(|c| (c.frequency, c.saved))
                    .collect::<BTreeSet<_>>(),
                [(2, false), (3, true)].into()
            );
            for c in &before {
                s.delete_contact(c.id).await.unwrap();
            }
            assert_eq!(page(&s, "", ContactKind::All, 0, 10).await.items, []);
            assert!(!known(&s, "ann@example.com").await.written_to);

            // The user writes to one of them before they change their mind.
            s.wrote_to(vec![a("Ann", "ann@example.com")], now + 200)
                .await
                .unwrap();
            for c in &before {
                let back = s
                    .save_contact(Contact {
                        id: ContactId(0),
                        ..c.clone()
                    })
                    .await
                    .unwrap();
                let again = u32::from(c.email.starts_with("ann"));
                let last_contact = if again == 1 {
                    Some(now + 200)
                } else {
                    c.last_contact
                };
                let want = Contact {
                    id: back.id,
                    frequency: c.frequency + again,
                    last_contact,
                    ..c.clone()
                };
                assert_eq!(back, want);
                assert!(known(&s, &c.email).await.written_to);
            }
            // That was it: another undo would count everything twice.
            let ann = page(&s, "ann", ContactKind::All, 0, 10)
                .await
                .items
                .remove(0);
            let again = s
                .save_contact(Contact {
                    id: ContactId(0),
                    ..ann.clone()
                })
                .await
                .unwrap();
            assert_eq!((again.frequency, again.saved), (ann.frequency, true));
        });
    }

    #[test]
    fn names_are_recognised_whatever_the_order() {
        block_on(async {
            let dir = TempDir::new();
            let s = open(&dir).await;
            s.save_contact(new("Müller, Jörg", "jm@example.com"))
                .await
                .unwrap();
            s.block_sender("jorg@evil.example", true).await.unwrap();
            for n in ["Jörg Müller", "jorg MULLER", "Müller  Jörg"] {
                assert_eq!(
                    s.people_named(n).await.unwrap()[0].email,
                    "jm@example.com",
                    "{n}"
                );
            }
            for n in ["", "Jörg", "Jörg Müller Meier", "@"] {
                assert_eq!(s.people_named(n).await.unwrap(), [], "{n}");
            }
            assert_eq!(s.known_domains().await.unwrap(), ["example.com"]);
        });
    }

    #[test]
    fn importing_counts_what_is_new() {
        block_on(async {
            let dir = TempDir::new();
            let s = open(&dir).await;
            s.wrote_to(vec![a("Old", "a0@example.com")], 1)
                .await
                .unwrap();
            let mut many: Vec<_> = (0..1200)
                .map(|i| a(&format!("Person {i}"), &format!("a{i}@example.com")))
                .collect();
            many.push(a("nobody", "not an address"));
            many.push(a("Twice", "A1@example.com"));
            let r = s.import_contacts(many).await.unwrap();
            assert_eq!((r.imported, r.skipped), (1200, 2));
            let all = page(&s, "person", ContactKind::Saved, 0, 5000).await;
            assert_eq!((all.items.len(), all.total), (1200, 1200));
            let third = page(&s, "person", ContactKind::All, 1000, 500).await;
            assert_eq!((&third.items[..], third.total), (&all.items[1000..], 1200));
        });
    }

    /// Typing must not feel slow with a large address book.
    #[test]
    fn suggestions_are_quick() {
        block_on(async {
            let dir = TempDir::new();
            let s = open(&dir).await;
            let many = (0..20_000)
                .map(|i| a(&format!("Maria Sample{i}"), &format!("m{i}@example.com")))
                .collect();
            s.import_contacts(many).await.unwrap();
            let start = std::time::Instant::now();
            assert_eq!(s.suggest_people("m", 8).await.unwrap().len(), 8);
            assert_eq!(s.suggest_people("sample1999 ma", 8).await.unwrap().len(), 8);
            println!("two suggestions among 20 000: {:?}", start.elapsed());
        });
    }
}
