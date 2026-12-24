//! Conversations that the servers of the testbed have only now and then, or never.

use super::*;
use crate::testing::{Scripted, Store, connector, password};
use pr_types::{Flags, SyncScope};

/// What a server says when it opens a mailbox.
fn opened(exists: u32, next: u32, modseq: u64) -> String {
    format!(
        "S: * {exists} EXISTS
         S: * OK [UIDVALIDITY 7] numbers
         S: * OK [UIDNEXT {next}] the next one
         S: * OK [HIGHESTMODSEQ {modseq}] changes
         S: * OK [PERMANENTFLAGS (\\Seen \\Deleted \\*)] flags
         S: %open OK [READ-WRITE] done"
    )
}

fn message(seq: u32, uid: u32) -> String {
    format!(
        "S: * {seq} FETCH (UID {uid} FLAGS () INTERNALDATE \"01-Dec-2026 10:00:00 +0000\" RFC822.SIZE {uid}00 \
         BODY[HEADER.FIELDS (MESSAGE-ID)] \"Message-ID: <{uid}@example.org>\" \
         BODYSTRUCTURE (\"text\" \"plain\" NIL NIL NIL \"7bit\" 10 1))"
    )
}

/// Runs `sync` as often as there are scripts. All of them are one conversation. Returns the store
/// and what each sync has reported.
async fn syncs(scripts: &[String]) -> (Store, Vec<SyncReport>) {
    let hello = "S: * PREAUTH [CAPABILITY IMAP4rev1 CONDSTORE] ready\n".to_owned();
    let server = Scripted::new(&[&(hello + &scripts.join("\n"))]);
    let mut s = connector(server.port, password("secret"))
        .open()
        .await
        .unwrap();
    let (store, facts) = (Store::default(), Facts::default());
    let scope = SyncScope {
        id: "INBOX".into(),
        mailboxes: vec!["INBOX".into()],
        rank: 0,
        poll: None,
    };
    let mut reports = Vec::new();
    let mut failed = None;
    for _ in scripts {
        let ctx = store.context("INBOX");
        let job = Job {
            s: &mut s,
            facts: &facts,
            ctx: &ctx,
            scope: &scope,
            mailbox: "INBOX",
            labels: false,
            hurry: &|| false,
        };
        match sync(job).await {
            Ok(report) => reports.push(report),
            Err(e) => failed = failed.or(Some(e)),
        }
    }
    drop(s);
    server.finish();
    if let Some(e) = failed {
        panic!("{e} {:?}", e.detail);
    }
    (store, reports)
}

fn uids(store: &Store) -> Vec<u32> {
    store.rows_in("INBOX").into_keys().collect()
}

/// Three messages, and the next UID is 4 in truth, but the server says something else.
fn three(next: u32) -> String {
    let (opened, all) = (
        opened(3, next, 20),
        [message(1, 1), message(2, 2), message(3, 3)].join("\n"),
    );
    format!(
        "C: %open SELECT \"INBOX\" (CONDSTORE)\n{opened}\nC: %page FETCH 1:3 *\n{all}\nS: %page OK done"
    )
}

/// Stalwart gives out numbers for messages that somebody is moving in, and shows the messages
/// later.
#[tokio::test]
async fn numbers_that_are_announced_before_their_messages() {
    let later = |from: u32, exists: u32, news: &str| {
        let opened = opened(exists, 8, 25);
        format!(
            "C: %open SELECT \"INBOX\" (CONDSTORE)
             C: %new UID FETCH {from}:507 *
             C: %old UID FETCH 1:* (UID FLAGS) (CHANGEDSINCE *
             {opened}\n{news}
             S: %new OK done
             S: %old OK done"
        )
    };
    let nothing = later(4, 3, "").replace("1:* (UID", "1:3 (UID");
    let two =
        later(4, 5, &[message(4, 6), message(5, 7)].join("\n")).replace("1:* (UID", "1:3 (UID");
    let end = later(8, 5, "").replace("1:* (UID", "1:7 (UID");
    let (store, reports) = syncs(&[three(8), nothing, two, end]).await;
    assert_eq!(uids(&store), [1, 2, 3, 6, 7]);
    assert_eq!(
        reports.iter().map(|r| r.added).collect::<Vec<_>>(),
        [3, 0, 2, 0]
    );
}

/// The second message shows up below the third, which we know already.
fn late(rest: &str) -> String {
    let opened = opened(4, 4, 30);
    format!(
        "C: %open SELECT \"INBOX\" (CONDSTORE)
         C: %new UID FETCH 5:504 *
         C: %old UID FETCH 1:4 (UID FLAGS) (CHANGEDSINCE 20)
         {}
         S: %new OK done
         S: * 2 FETCH (UID 2 FLAGS (\\Seen) MODSEQ (25))
         S: * 4 FETCH (UID 4 FLAGS (\\Seen) MODSEQ (26))
         S: %old OK done
         C: %search UID SEARCH *
         S: * SEARCH 1 2 3 4
         S: %search OK done
         {rest}",
        opened.replace("UIDNEXT 4", "UIDNEXT 5")
    )
}

fn without_the_second() -> String {
    let (opened, all) = (
        opened(3, 5, 20),
        [message(1, 1), message(2, 3), message(3, 4)].join("\n"),
    );
    format!(
        "C: %open SELECT \"INBOX\" (CONDSTORE)\n{opened}\nC: %page FETCH 1:3 *\n{all}\nS: %page OK done"
    )
}

/// The store ignores updates of messages it does not know.
#[tokio::test]
async fn a_change_of_a_message_we_never_saw() {
    let rest = format!(
        "C: %again UID FETCH 2 (UID FLAGS INTERNALDATE*\n{}\nS: %again OK done",
        message(2, 2)
    );
    let (store, reports) = syncs(&[without_the_second(), late(&rest)]).await;
    assert_eq!(uids(&store), [1, 2, 3, 4]);
    assert_eq!(
        (reports[1].added, reports[1].updated, reports[1].removed),
        (1, 1, 0)
    );
    assert_eq!(store.rows_in("INBOX")[&4].flags, Flags::SEEN);
}

/// Otherwise nothing would ever change in this mailbox again.
#[tokio::test]
async fn one_that_cannot_be_read_does_not_stop_the_others() {
    let rest = "C: %again UID FETCH 2 (UID FLAGS INTERNALDATE*
         S: %again NO [SERVERBUG] Internal error occurred
         C: %there UID SEARCH UID 2
         S: * SEARCH 2
         S: %there OK done
         C: %x UID FETCH 2 (UID FLAGS INTERNALDATE*
         S: %x NO [SERVERBUG] Internal error occurred
         C: %x UID FETCH 2 (UID FLAGS INTERNALDATE*
         S: %x NO [SERVERBUG] Internal error occurred
         C: %x UID FETCH 2 (UID FLAGS)
         S: * 2 FETCH (UID 2 FLAGS (\\Seen))
         S: %x OK done";
    let (store, reports) = syncs(&[without_the_second(), late(rest)]).await;
    assert_eq!(uids(&store), [1, 2, 3, 4]);
    let rows = store.rows_in("INBOX");
    assert_eq!(
        (rows[&2].flags, rows[&2].message_id.as_deref()),
        (Flags::SEEN, None)
    );
    assert_eq!((rows[&4].flags, reports[1].updated), (Flags::SEEN, 1));
}
