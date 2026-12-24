//! Whether the store has what Google has.

use super::{
    Client,
    google::{Mail, Place, World},
};
use pr_types::{AuthMethod, Flags, ServerConfig, TlsMode};
use std::collections::BTreeSet;

/// Our program, which believes that Google is at this port.
pub fn client(port: u16) -> Client {
    let config = ServerConfig {
        host: "127.0.0.1".into(),
        port,
        tls: TlsMode::None,
        username: "joe@example.com".into(),
        auth: AuthMethod::Auto,
    };
    let client = Client::new(config, "app password");
    client.store.lock().multi = true;
    client
}

/// The ids of the labels of a message, and those of its flags that are kept.
fn seen_as(m: &Mail, folder: String) -> (BTreeSet<String>, Flags) {
    let (mut mailboxes, mut flags) = (BTreeSet::from([folder]), Flags::empty());
    for l in m.labels.iter().filter(|_| m.place == Place::All) {
        match l.as_str() {
            "\\Important" => flags |= Flags::IMPORTANT,
            _ => drop(mailboxes.insert(format!("gl:{l}"))),
        }
    }
    for f in &m.flags {
        match f.as_str() {
            "\\Seen" => flags |= Flags::SEEN,
            "\\Answered" => flags |= Flags::ANSWERED,
            "\\Flagged" => flags |= Flags::FLAGGED,
            "\\Draft" => flags |= Flags::DRAFT,
            k => match Flags::from_keyword(k) {
                Some(f) => flags |= f,
                None => drop(mailboxes.insert(format!("kw:{}", k.to_lowercase()))),
            },
        }
    }
    (mailboxes, flags)
}

/// Panics if the store does not have exactly what Google has. `only`: except for messages without
/// any of these labels, which must not be there.
pub fn compare_with(client: &Client, w: &World, only: Option<&[&str]>) {
    let store = client.store.lock();
    let mut wrong = Vec::new();
    let mut expected = 0;
    for (id, m) in &w.mails {
        let folder = match m.place {
            Place::All => w.all_mail(),
            Place::Spam => w.spam_folder(),
            Place::Trash => w.trash_folder(),
        };
        let at = (
            folder.clone(),
            w.uidvalidity(&folder),
            w.uid(&folder, *id).unwrap(),
        );
        let (mailboxes, flags) = seen_as(m, folder);
        if only.is_some_and(|o| m.place == Place::All && !o.iter().any(|l| mailboxes.contains(*l)))
        {
            continue;
        }
        expected += 1;
        let global = Some(id.to_string());
        let rows: Vec<_> = store
            .rows
            .values()
            .filter(|r| r.global_id == global)
            .collect();
        match rows.as_slice() {
            [row] if row.at.as_ref() != Some(&at) => {
                wrong.push(format!("{id}: at {:?}, not {at:?}", row.at))
            }
            [row] if row.mailboxes != mailboxes => {
                wrong.push(format!("{id}: {:?}, not {mailboxes:?}", row.mailboxes))
            }
            [row] if row.flags != flags & row.known => {
                wrong.push(format!("{id}: {:?}, not {flags:?}", row.flags))
            }
            [row] if !row.known.contains(Flags::SEEN | Flags::FLAGGED) => {
                wrong.push(format!("{id}: knows {:?}", row.known))
            }
            [row] if row.known.contains(Flags::IMPORTANT) != (m.place == Place::All) => {
                wrong.push(format!("{id}: important"))
            }
            [row] if row.received_at != m.date || row.size != m.raw.len() as u64 => {
                wrong.push(format!("{id}: date or size"))
            }
            [_] => {}
            rows => wrong.push(format!("{id}: {} rows, {:?}", rows.len(), m.labels)),
        }
    }
    let there = store.rows.values().filter(|r| r.at.is_some()).count();
    if there != expected {
        wrong.push(format!("{there} rows, not {expected}"));
    }
    wrong.truncate(10);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert_eq!(w.complaints, Vec::<String>::new());
}

pub fn compare(client: &Client, w: &World) {
    compare_with(client, w, None);
}
