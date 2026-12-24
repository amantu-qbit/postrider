//! Contacts: people the user has written to, and those who were saved.
//!
//! The store has one entry for each address. Address books come in as vCards or as tables with one person in each
//! line, whatever the file is called, and leave as the one or the other. Files are read and written in one go,
//! because even a large address book is small.

mod files;
mod table;
#[cfg(test)]
mod tests;

use crate::compute::compute;
use crate::session::Session;
use pr_mime::{VCard, parse_vcards, write_vcards};
use pr_types::api::{
    AppEvent, Contact, ContactListReq, ContactPage, ContactQuery, ContactRef, ExportContactsReq,
    ImportReq, ImportRes,
};
use pr_types::{Address, Category, ContactId, Error, ErrorKind, Result};
use std::sync::Arc;

/// Nobody is called like this. Somebody has pasted a text into the field.
const LONGEST_SEARCH: usize = 500;
/// More are hardly wanted while typing.
const MOST_SUGGESTED: u32 = 50;
/// How many addresses a file may bring.
const MOST_PEOPLE: usize = 50_000;
/// Cut here before a name is copied for each address of its owner. The store keeps even less.
const LONGEST_NAME: usize = 800;

/// `contacts.suggest`
pub(crate) async fn suggest(s: &Arc<Session>, req: ContactQuery) -> Result<Vec<Contact>> {
    if req.text.len() > LONGEST_SEARCH {
        return Ok(Vec::new());
    }
    s.store
        .suggest_people(&req.text, req.limit.min(MOST_SUGGESTED))
        .await
}

/// `contacts.list`
pub(crate) async fn list(s: &Arc<Session>, req: ContactListReq) -> Result<ContactPage> {
    if req.text.len() > LONGEST_SEARCH {
        return Ok(ContactPage {
            items: Vec::new(),
            total: 0,
        });
    }
    s.store.contacts(req).await
}

/// `contacts.save`
pub(crate) async fn save(s: &Arc<Session>, req: Contact) -> Result<Contact> {
    let email = address(&req.email)
        .ok_or_else(|| Error::invalid("Enter an address like name@example.com"))?;
    let who = Contact { email, ..req };
    let me = s.clone();
    s.finish(async move {
        let new = keep(&me, who).await?;
        me.send(AppEvent::ContactsChanged);
        Ok(new)
    })
    .await
}

async fn keep(s: &Session, mut who: Contact) -> Result<Contact> {
    if who.id.0 != 0 {
        match s.store.save_contact(who.clone()).await {
            // Deleted before, and now that is undone.
            Err(e) if e.kind == ErrorKind::NotFound => who.id = ContactId(0),
            other => return other,
        }
    }
    // Whoever adds somebody by the address may not know what was decided about it long ago.
    let known = decided(s, &who.email).await?;
    who.blocked |= known.blocked;
    who.allow_images |= known.allow_images;
    who.category = who.category.or(known.category);
    s.store.save_contact(who).await
}

struct Decided {
    blocked: bool,
    allow_images: bool,
    category: Option<Category>,
}

/// What the user has decided about exactly this address. What holds for everybody at its domain is left out,
/// because it must not outlast that decision.
async fn decided(s: &Session, email: &str) -> Result<Decided> {
    let own = s
        .store
        .sender_decisions()
        .await?
        .into_iter()
        .find(|e| e.sender == email);
    let domain = email
        .rfind('@')
        .and_then(|at| email.get(at..))
        .unwrap_or_default();
    let mut tabs = s
        .store
        .senders(vec![email.to_owned(), domain.to_owned()])
        .await?
        .into_iter()
        .map(|k| k.category);
    let (address, domain) = (tabs.next().flatten(), tabs.next().flatten());
    Ok(Decided {
        blocked: own.as_ref().is_some_and(|e| e.blocked),
        allow_images: own.is_some_and(|e| e.allow_images),
        category: address.filter(|_| address != domain),
    })
}

/// `contacts.delete`
pub(crate) async fn delete(s: &Arc<Session>, req: ContactRef) -> Result<()> {
    let me = s.clone();
    s.finish(async move {
        me.store.delete_contact(req.contact_id).await?;
        me.send(AppEvent::ContactsChanged);
        Ok(())
    })
    .await
}

/// `contacts.import`
pub(crate) async fn import(s: &Arc<Session>, req: ImportReq) -> Result<ImportRes> {
    let path = s.paths.check(&req.path)?;
    let data = files::read(path).await?;
    let found = compute(move || read(data)).await??;
    let me = s.clone();
    s.finish(async move {
        let result = me.store.import_contacts(found.people).await;
        // Also after an error: the store takes them in portions.
        me.send(AppEvent::ContactsChanged);
        let done = result?;
        Ok(ImportRes {
            skipped: done.skipped.saturating_add(found.without_address),
            ..done
        })
    })
    .await
}

/// `contacts.export`
pub(crate) async fn export(s: &Arc<Session>, req: ExportContactsReq) -> Result<()> {
    let path = s.paths.check(&req.path)?;
    let all = ContactListReq {
        text: String::new(),
        kind: req.kind,
        offset: 0,
        limit: u32::MAX,
    };
    let people = s.store.contacts(all).await?.items;
    if people.is_empty() {
        return Err(Error::not_found("There is nobody to export"));
    }
    let is_table = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("csv"));
    let text = compute(move || {
        if is_table {
            table::write(&people)
        } else {
            cards(people)
        }
    })
    .await?;
    files::write(path, text.into_bytes()).await
}

fn cards(people: Vec<Contact>) -> String {
    let cards: Vec<_> = people
        .into_iter()
        .map(|c| VCard {
            name: c.name,
            emails: vec![c.email],
        })
        .collect();
    write_vcards(&cards)
}

/// What a file has brought.
#[derive(Debug, Default, PartialEq, Eq)]
struct Found {
    people: Vec<Address>,
    without_address: u32,
}

impl Found {
    fn add(&mut self, name: &str, emails: impl IntoIterator<Item = String>) -> Result<()> {
        let name = name
            .get(..name.floor_char_boundary(LONGEST_NAME))
            .unwrap_or_default();
        let before = self.people.len();
        for email in emails {
            if self.people.iter().skip(before).any(|p| p.email == email) {
                continue;
            }
            if self.people.len() == MOST_PEOPLE {
                return Err(Error::invalid(
                    "There are more than 50,000 addresses in this file. Divide it into smaller ones.",
                ));
            }
            self.people.push(Address {
                name: (!name.is_empty()).then(|| name.to_owned()),
                email,
            });
        }
        if self.people.len() == before {
            self.without_address = self.without_address.saturating_add(1);
        }
        Ok(())
    }
}

/// Everybody in a file. Its name says little about what it is, so the content decides.
fn read(data: Vec<u8>) -> Result<Found> {
    let text = table::decode(&data);
    let mut found = Found::default();
    if text
        .lines()
        .any(|l| l.trim().eq_ignore_ascii_case("BEGIN:VCARD"))
    {
        // Each line can have its own charset.
        drop(text);
        for card in parse_vcards(&data) {
            found.add(&card.name, card.emails.iter().filter_map(|e| address(e)))?;
        }
    } else {
        drop(data);
        table::read(&text, &mut found)?;
    }
    if found.people.is_empty() {
        return Err(Error::invalid("There are no email addresses in this file"));
    }
    Ok(found)
}

/// An address as it is compared and stored, unless it cannot be one. Whether somebody has it only a message to it
/// can tell.
fn address(typed: &str) -> Option<String> {
    let email = typed.trim().to_lowercase();
    let (local, domain) = email.rsplit_once('@')?;
    let is_odd = |c: char| c.is_whitespace() || c.is_control() || "<>(),;\"\\".contains(c);
    let is_local = !local.is_empty() && !local.contains('@');
    let is_domain = domain.split('.').all(|label| !label.is_empty());
    // Two more characters surround it on its way to a server, which has to accept 256.
    (is_local && is_domain && email.len() <= 254 && !email.contains(is_odd)).then_some(email)
}
