//! An account with some mailboxes, and filters for it.

use super::super::compose::{Entry, Site};
use super::super::shared::{Deed, Home, Names, Shared};
use super::model::caps;
use pr_store::StoredMailbox;
use pr_types::api::{Account, Identity, Mailbox};
use pr_types::*;

pub const ACCOUNT: AccountId = AccountId(1);
pub const NOW: Timestamp = 1_800_000_000;
/// Longer ago than anything has to be careful about.
pub const LONG_AGO: Timestamp = NOW - 1_000_000;
pub const DEVICE: &str = "0000000000000001";

const BOXES: &[(&str, MailboxKind, Option<MailboxRole>)] = &[
    ("INBOX", MailboxKind::Folder, Some(MailboxRole::Inbox)),
    ("Archive", MailboxKind::Folder, Some(MailboxRole::Archive)),
    ("Trash", MailboxKind::Folder, Some(MailboxRole::Trash)),
    ("Junk", MailboxKind::Folder, Some(MailboxRole::Junk)),
    ("Work", MailboxKind::Folder, None),
    ("Home", MailboxKind::Folder, None),
    ("kw:urgent", MailboxKind::Label, None),
];

pub fn account(id: AccountId, email: &str) -> Account {
    let server = ServerConfig {
        host: "mail.example.com".into(),
        port: 993,
        tls: TlsMode::Implicit,
        username: email.into(),
        auth: AuthMethod::Auto,
    };
    Account {
        id,
        email: email.into(),
        name: String::new(),
        color: String::new(),
        config: AccountConfig {
            incoming: Incoming::Imap {
                server: server.clone(),
            },
            outgoing: Outgoing::Smtp {
                server: server.clone(),
            },
            sieve: Some(ServerConfig {
                port: 4190,
                ..server
            }),
            sign_in: SignIn::Password,
        },
        own_smtp_password: false,
        caps: ProviderCaps {
            keywords: true,
            ..ProviderCaps::default()
        },
        enabled: true,
        position: 0,
        identities: vec![Identity {
            id: IdentityId(id.0),
            account_id: id,
            name: "Me".into(),
            email: email.into(),
            reply_to: None,
            signature_html: String::new(),
            is_default: true,
            pgp_key: None,
            smime_cert: None,
            sign_by_default: false,
            encrypt_when_possible: false,
        }],
        only_here: 0,
        certificate_exceptions: Vec::new(),
    }
}

pub fn me() -> Account {
    account(ACCOUNT, "me@example.com")
}

/// The mailboxes of an account. Those of the second one have other numbers.
pub fn stored_of(account: AccountId) -> Vec<StoredMailbox> {
    let one = |(n, (name, kind, role)): (usize, &(&str, MailboxKind, Option<MailboxRole>))| {
        StoredMailbox {
            id: MailboxId((account.0 - 1) * 100 + n as i64 + 1),
            account_id: account,
            synced: true,
            remote: RemoteMailbox {
                remote_id: (*name).into(),
                path: vec![(*name).into()],
                parent: None,
                stable_id: None,
                role: *role,
                kind: *kind,
                selectable: true,
                subscribed: true,
                can_rename: true,
                can_delete: true,
                total: None,
                unread: None,
                color: None,
            },
        }
    };
    BOXES.iter().enumerate().map(one).collect()
}

pub fn stored() -> Vec<StoredMailbox> {
    stored_of(ACCOUNT)
}

/// As the interface sees them.
pub fn shown(stored: &[StoredMailbox]) -> Vec<Mailbox> {
    let one = |m: &StoredMailbox| Mailbox {
        id: m.id,
        account_id: m.account_id,
        parent_id: None,
        name: m.remote.remote_id.clone(),
        role: m.remote.role,
        kind: m.remote.kind,
        color: None,
        position: 0,
        hidden: false,
        synced: true,
        selectable: true,
        can_rename: true,
        can_delete: true,
        total: 0,
        unread: 0,
    };
    stored.iter().map(one).collect()
}

pub fn id(name: &str) -> MailboxId {
    let at = BOXES.iter().position(|(n, _, _)| *n == name).unwrap();
    MailboxId(at as i64 + 1)
}

pub fn name(id: MailboxId) -> String {
    BOXES[id.0 as usize - 1].0.into()
}

pub(super) fn names() -> Names {
    Names::new(&me(), &shown(&stored()), &stored())
}

pub(super) fn site(extensions: &str) -> Site {
    Site::new(caps(extensions), &me(), &stored())
}

/// `query → deeds`, and `!` at the end if no other filter is to follow.
pub(super) fn entry(key: &str, query: &str, deeds: &[Deed], stop: bool) -> Entry {
    Entry {
        key: key.into(),
        shared: Shared {
            name: format!("filter {key}"),
            on: true,
            query: query.into(),
            deeds: deeds.to_vec(),
            stop,
            homes: vec![Home {
                device: DEVICE.into(),
                since: 0,
            }],
        },
    }
}

pub(super) fn into(folder: &str) -> Deed {
    Deed::Move(folder.into())
}

pub(super) fn to(address: &str) -> Deed {
    Deed::Forward(address.into())
}
