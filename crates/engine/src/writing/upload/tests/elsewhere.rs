//! Another device works with the same drafts.

use super::super::elsewhere::{Heard, News, Version, decide, is_being_written, version};
use super::*;
use crate::testing::server::Seen;
use crate::writing::draft_save;
use crate::writing::testing::{start, up_to_date};
use pr_types::api::{ComposeFrom, MailboxRef, SaveDraftReq};
use pr_types::{MailboxKind, MailboxRole, RemoteMailbox};

/// What another program makes of a draft: a new message, and the old one is deleted.
fn continued(server: &FakeServer, m: &Seen, text: &str) {
    let new = raw_of(server, m)
        .replace("At <b>one</b>?", text)
        .replace(m.message_id.as_deref().unwrap(), "other@phone.example");
    let id = server.deliver("Drafts", new);
    server.flag(id, Flags::DRAFT | Flags::SEEN, Flags::empty());
    server.delete(m.id);
}

/// Waits until the interface hears that there is nothing to go on with.
async fn gone(b: &mut Bench, d: &Draft) {
    b.event("it is gone", |e| match e {
        AppEvent::DraftChanged {
            draft_id,
            gone: true,
        } if *draft_id == d.id => Some(()),
        _ => None,
    })
    .await;
}

/// The same message under another name, as a program makes it that sends the draft.
fn sent(server: &FakeServer, m: &Seen) -> String {
    let id = m.message_id.as_deref().unwrap();
    raw_of(server, m).replace(id, &format!("sent-{id}"))
}

#[tokio::test]
async fn one_that_was_sent_elsewhere_is_gone_here_too() {
    for style in STYLES {
        let mut b = bench(style).await;
        let mut d = empty(&b).await;
        save(&b, &mut d).await;
        let m = uploaded(&mut b, d.id).await;
        b.server.deliver("Sent", sent(&b.server, &m));
        let all = b.role(MailboxRole::Sent);
        b.until("the message is here", || async {
            b.list(all.clone()).await.len() == 1
        })
        .await;
        b.server.delete(m.id);
        gone(&mut b, &d).await;
        assert!(drafts::stored(&b.session, d.id).await.unwrap().is_none());
        quiet(&b).await;
        assert_eq!(drafts_of(&b.server), [""; 0], "{style:?}");
        for role in [MailboxRole::Drafts, MailboxRole::Trash] {
            let rows = b.list(b.role(role)).await;
            assert!(rows.is_empty(), "{style:?} {role:?} {rows:?}");
        }
        assert_eq!(b.list(all).await.len(), 1);
    }
}

/// Many programs delete the draft before they file the message.
#[tokio::test]
async fn what_was_sent_can_be_there_a_moment_later() {
    for style in STYLES {
        // On a busy computer this moment can be longer than anybody waits.
        for _ in 0..20 {
            let mut b = bench(style).await;
            let mut d = empty(&b).await;
            save(&b, &mut d).await;
            let m = uploaded(&mut b, d.id).await;
            let message = sent(&b.server, &m);
            let began = Instant::now();
            b.server.delete(m.id);
            b.until("it is known here", || async {
                !stored(&b, d.id).await.on_server
            })
            .await;
            b.server.deliver("Sent", message);
            let all = b.role(MailboxRole::Sent);
            b.until("the message is here", || async {
                b.list(all.clone()).await.len() == 1
            })
            .await;
            let in_time = began.elapsed() < b.session.pace(Duration::from_secs(20));
            gone(&mut b, &d).await;
            if in_time {
                assert!(drafts::stored(&b.session, d.id).await.unwrap().is_none());
                break;
            }
        }
    }
}

/// Such a server is asked for everything only every five minutes.
#[tokio::test]
async fn a_server_that_announces_nothing_is_asked_for_what_was_sent() {
    // On a busy computer the answer can come later than anybody waits.
    for _ in 0..20 {
        let server = FakeServer::new(Style::Folders)
            .with(|o| (o.push, o.poll) = (false, Duration::from_secs(300)));
        let mut b = Bench::new(server).await;
        let mut d = empty(&b).await;
        save(&b, &mut d).await;
        let m = uploaded(&mut b, d.id).await;
        b.server.deliver("Sent", sent(&b.server, &m));
        b.server.delete(m.id);
        // Only half of it is seen for now.
        b.account().mailbox_changed("Drafts");
        gone(&mut b, &d).await;
        if drafts::stored(&b.session, d.id).await.unwrap().is_none() {
            assert_eq!(b.list(b.role(MailboxRole::Sent)).await.len(), 1);
            return;
        }
        assert_eq!(b.list(b.role(MailboxRole::Trash)).await.len(), 1);
    }
    panic!("nobody has looked into Sent");
}

/// The user has thrown it away there, or the server has lost it. Of a single one nobody can tell.
#[tokio::test]
async fn one_that_disappears_can_be_taken_out_of_the_trash() {
    for style in STYLES {
        for lost in [false, true] {
            if lost && style == Style::Labels {
                // There it is seen first that the message is gone, and then that the mailbox is. So the draft is in
                // the inbox, see below.
                continue;
            }
            let mut b = bench(style).await;
            let mut d = empty(&b).await;
            paste(&b, &d, "notes.txt", b"my notes").await;
            save(&b, &mut d).await;
            let m = uploaded(&mut b, d.id).await;
            if lost {
                b.server.drop_mailbox("Drafts");
            } else {
                b.server.delete(m.id);
            }
            gone(&mut b, &d).await;
            quiet(&b).await;
            assert_eq!(drafts_of(&b.server), [""; 0], "{style:?}");
            assert!(b.list(b.role(MailboxRole::Drafts)).await.is_empty());
            let trash = b.list(b.role(MailboxRole::Trash)).await;
            assert_eq!(trash.len(), 1, "{style:?} {lost} {trash:?}");
            assert_eq!(trash[0].subject, d.subject);
            let there = b.session.store.thread(trash[0].id).await.unwrap();
            assert!(there.detail.drafts.is_empty(), "nobody is writing it");
            let message_id = there.messages[0].id;

            let from = ComposeFrom::EditAsNew { message_id };
            let mut again = start(&b, from).await.unwrap();
            assert_eq!((again.id, &again.html), (d.id, &d.html));
            assert_eq!(again.attachments[0].name, "notes.txt");
            assert_eq!(b.list(b.role(MailboxRole::Trash)).await.len(), 1);
            write(&b, &mut again, "After all").await;
            assert!(b.list(b.role(MailboxRole::Trash)).await.is_empty());
            uploaded(&mut b, d.id).await;
            let there = drafts_of(&b.server);
            assert!(
                there.len() == 1
                    && there[0].contains("After all")
                    && there[0].contains("notes.txt"),
                "{there:?}"
            );
        }
    }
}

/// Write a draft, and throw it away on another device.
async fn thrown_away(b: &mut Bench, text: &str) -> Draft {
    let mut d = empty(b).await;
    write(b, &mut d, text).await;
    up_to_date(b).await;
    let there = b.server.messages("Drafts");
    let is_it = |m: &&Seen| raw_of(&b.server, m).contains(text);
    b.server.delete(there.iter().find(is_it).unwrap().id);
    gone(b, &d).await;
    d
}

/// Servers empty their trash. Here they would stay for ever, with their files.
#[tokio::test]
async fn after_a_month_in_the_trash_it_is_deleted() {
    for style in STYLES {
        let mut b = bench(style).await;
        let mut wanted = thrown_away(&mut b, "wanted").await;
        let old = thrown_away(&mut b, "old").await;
        write(&b, &mut wanted, "wanted after all").await;
        b.session.pass_time(29 * 24 * 3600);
        // Whenever one is thrown away, it is seen what is old.
        let second = thrown_away(&mut b, "a month later").await;
        assert!(drafts::stored(&b.session, old.id).await.unwrap().is_some());
        b.session.pass_time(2 * 24 * 3600);
        let third = thrown_away(&mut b, "and two days").await;
        b.until("the old one is deleted", || async {
            drafts::stored(&b.session, old.id).await.unwrap().is_none()
        })
        .await;
        quiet(&b).await;
        for d in [&wanted, &second, &third] {
            assert_eq!(stored(&b, d.id).await.html, d.html, "{style:?}");
        }
        assert_eq!(b.list(b.role(MailboxRole::Trash)).await.len(), 2);
        assert_eq!(b.list(b.role(MailboxRole::Drafts)).await.len(), 1);
    }
}

/// The server knows nothing of it.
#[tokio::test]
async fn emptying_the_trash_deletes_it_too() {
    for style in STYLES {
        let mut b = bench(style).await;
        let d = thrown_away(&mut b, "not wanted any more").await;
        let boxes = b.session.store.mailboxes().await.unwrap();
        let trash = boxes.iter().find(|m| m.role == Some(MailboxRole::Trash));
        let mailbox_id = trash.unwrap().id;
        crate::mailboxes::empty(&b.session, MailboxRef { mailbox_id })
            .await
            .unwrap();
        assert!(drafts::stored(&b.session, d.id).await.unwrap().is_none());
        quiet(&b).await;
        for role in [MailboxRole::Drafts, MailboxRole::Trash] {
            let rows = b.list(b.role(role)).await;
            assert!(rows.is_empty(), "{style:?} {role:?} {rows:?}");
        }
        assert_eq!(drafts_of(&b.server), [""; 0], "{style:?}");
    }
}

/// Somebody tidies up on the phone. Together these are as many as a server loses that forgets everything.
#[tokio::test]
async fn several_can_be_thrown_away_one_after_the_other() {
    for style in STYLES {
        let mut b = bench(style).await;
        let mut all = Vec::new();
        for n in 0..4 {
            let mut d = empty(&b).await;
            d.subject = format!("Lunch {n}");
            save(&b, &mut d).await;
            all.push((d.id, uploaded(&mut b, d.id).await));
        }
        let trash = b.role(MailboxRole::Trash);
        for (n, (id, m)) in all.iter().enumerate() {
            b.server.delete(m.id);
            b.until("it was looked at", || async {
                let note = b.session.store.note(None, "drafts_lost").await.unwrap();
                let note = note.unwrap_or_else(|| "[]".into());
                let all: Vec<(DraftId, Version, bool)> = serde_json::from_str(&note).unwrap();
                all.iter().any(|(d, _, was_seen)| d == id && *was_seen)
                    || b.list(trash.clone()).await.len() > n
            })
            .await;
        }
        b.until("all are in the trash", || async {
            b.list(trash.clone()).await.len() == all.len()
        })
        .await;
        assert!(b.list(b.role(MailboxRole::Drafts)).await.is_empty());
    }
}

/// A window in which nobody types can still show it.
#[tokio::test]
async fn whoever_goes_on_with_it_brings_it_back() {
    for style in STYLES {
        let mut b = bench(style).await;
        let mut d = empty(&b).await;
        save(&b, &mut d).await;
        let m = uploaded(&mut b, d.id).await;
        b.server.delete(m.id);
        gone(&mut b, &d).await;
        write(&b, &mut d, "At two?").await;
        uploaded(&mut b, d.id).await;
        let there = drafts_of(&b.server);
        assert!(there.len() == 1 && there[0].contains("At two?"));
        assert!(b.list(b.role(MailboxRole::Trash)).await.is_empty());
        let rows = b.list(b.role(MailboxRole::Drafts)).await;
        assert_eq!(rows.len(), 1, "{style:?}");
    }
}

/// Nothing is on its way to the server, not even a mailbox that it does not have yet.
async fn at_rest() -> Bench {
    let b = idle().await;
    for (name, role) in [
        ("Drafts", MailboxRole::Drafts),
        ("Trash", MailboxRole::Trash),
    ] {
        let mailbox = RemoteMailbox {
            remote_id: name.into(),
            path: vec![name.into()],
            parent: None,
            stable_id: None,
            role: Some(role),
            kind: MailboxKind::Folder,
            selectable: true,
            subscribed: true,
            can_rename: false,
            can_delete: false,
            total: None,
            unread: None,
            color: None,
        };
        let store = &b.session.store;
        store.add_mailbox(b.id, mailbox, None).await.unwrap();
    }
    b
}

/// It is saved at any moment while it is decided what becomes of the version before, of which the copy is gone.
#[tokio::test(flavor = "multi_thread")]
async fn the_newest_words_do_not_follow_the_old_ones_into_the_trash() {
    const TIMES: u32 = 400;
    let b = at_rest().await;
    let mut all = Vec::new();
    for _ in 0..TIMES {
        let mut d = empty(&b).await;
        save(&b, &mut d).await;
        // It is in Drafts, and neither on the server nor on the way there.
        b.session.store.withdraw_draft(d.id).await.unwrap();
        let heard = Heard::now(version(&stored(&b, d.id).await), true);
        let news = News::from([(d.id, heard)]);
        all.push((d, news));
    }
    // Nobody looks for what has become of it any longer.
    tokio::time::sleep(b.session.pace(Duration::from_secs(31))).await;
    let (d, mut news) = all.pop().unwrap();
    decide(&b.session, &mut news).await.unwrap();
    let now = stored(&b, d.id).await;
    let is_shown = is_being_written(&b.session, &now).await.unwrap();
    assert!(!is_shown, "without a new version it belongs into the trash");
    let mut takes = Duration::from_millis(4);
    let end = Instant::now() + Duration::from_secs(10);
    for (n, (mut d, mut news)) in (0..).zip(all) {
        if Instant::now() > end {
            // The computer is busy.
            break;
        }
        d.html = "<div>The newest words</div>".into();
        let (s, draft) = (b.session.clone(), d.clone());
        let force = false;
        let began = Instant::now();
        let saving = tokio::spawn(async move {
            draft_save(&s, SaveDraftReq { draft, force }).await.unwrap();
            began.elapsed()
        });
        while began.elapsed() < takes * (n * 37 % 100) / 50 {
            tokio::task::yield_now().await;
        }
        decide(&b.session, &mut news).await.unwrap();
        takes = (takes * 7 + saving.await.unwrap()) / 8;
        let now = stored(&b, d.id).await;
        assert_eq!(now.html, d.html);
        let is_shown = is_being_written(&b.session, &now).await.unwrap();
        assert!(is_shown, "{n}, {takes:?}: they are in the trash");
        let waiting = b.session.store.draft_uploads().await.unwrap();
        assert!(waiting.iter().any(|w| w.id == d.id), "{n}");
    }
}

/// What nobody else may read stays here, which looks the same as if a server had lost it. If the program has ended
/// meanwhile, the only difference is that this is another version.
#[tokio::test]
async fn a_secret_that_was_written_since_stays() {
    let b = at_rest().await;
    let mut d = empty(&b).await;
    save(&b, &mut d).await;
    let heard = Heard::now(version(&stored(&b, d.id).await), true);
    d.encrypt = true;
    write(&b, &mut d, "The secret").await;
    // There is no key for a copy that only the user can read.
    upload(&b.session, d.id).await.unwrap();
    assert!(b.session.store.draft_uploads().await.unwrap().is_empty());
    tokio::time::sleep(b.session.pace(Duration::from_secs(31))).await;
    let mut news = News::from([(d.id, heard)]);
    decide(&b.session, &mut news).await.unwrap();
    assert!(news.is_empty());
    let now = stored(&b, d.id).await;
    assert!(now.html.contains("The secret"));
    assert!(is_being_written(&b.session, &now).await.unwrap());
}

/// Two drafts of this device are not taken for versions of each other.
#[tokio::test]
async fn two_that_look_the_same_are_both_kept() {
    for style in STYLES {
        let mut b = bench(style).await;
        let mut all = Vec::new();
        for text in ["one", "two"] {
            let mut d = empty(&b).await;
            write(&b, &mut d, text).await;
            let m = uploaded(&mut b, d.id).await;
            all.push((d, m));
        }
        all.iter().for_each(|(_, m)| b.server.delete(m.id));
        b.until("both are in the trash", || async {
            b.list(b.role(MailboxRole::Trash)).await.len() == 2
        })
        .await;
        for (d, _) in &all {
            assert_eq!(stored(&b, d.id).await.html, d.html, "{style:?}");
        }
    }
}

#[tokio::test]
async fn one_that_was_continued_elsewhere_is_there_once() {
    for style in STYLES {
        let mut b = bench(style).await;
        let mut d = empty(&b).await;
        save(&b, &mut d).await;
        let m = uploaded(&mut b, d.id).await;
        continued(&b.server, &m, "At three?");
        b.until("the old one is gone", || async {
            drafts::stored(&b.session, d.id).await.unwrap().is_none()
        })
        .await;
        quiet(&b).await;
        let all = drafts_of(&b.server);
        assert!(
            all.len() == 1 && all[0].contains("At three?"),
            "{style:?} {all:?}"
        );
        b.until("the list shows only the new one", || async {
            b.list(b.role(MailboxRole::Drafts)).await.len() == 1
        })
        .await;
    }
}

#[tokio::test]
async fn nothing_newer_is_lost_to_another_device() {
    for style in STYLES {
        for offline in [false, true] {
            let mut b = bench(style).await;
            let mut d = empty(&b).await;
            save(&b, &mut d).await;
            let m = uploaded(&mut b, d.id).await;
            b.server.offline(offline);
            write(&b, &mut d, "At four, from here?").await;
            if offline {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            continued(&b.server, &m, "At three?");
            b.server.heal();
            b.until("both are there", || async {
                drafts_of(&b.server).len() == 2
            })
            .await;
            quiet(&b).await;
            let all = drafts_of(&b.server).join("\n");
            assert!(
                all.contains("At four, from here?") && all.contains("At three?"),
                "{style:?} {offline} {all}"
            );
            assert_eq!(stored(&b, d.id).await.html, d.html);
            assert!(stored(&b, d.id).await.on_server);
        }
    }
}

#[tokio::test]
async fn a_server_that_forgets_everything_does_not_take_the_drafts_with_it() {
    for style in STYLES {
        let mut b = bench(style).await;
        let mut all = Vec::new();
        for _ in 0..4 {
            let mut d = empty(&b).await;
            save(&b, &mut d).await;
            uploaded(&mut b, d.id).await;
            all.push(d);
        }
        // In one go, as after a restored backup.
        b.server.drop_mailbox("Drafts");
        quiet(&b).await;
        // Without a mailbox for drafts they are in the inbox.
        b.until("all of them can be seen", || async {
            let drafts = b.list(b.role(MailboxRole::Drafts)).await.len();
            drafts + b.inbox().await.len() == all.len()
        })
        .await;
        for d in &all {
            assert_eq!(stored(&b, d.id).await.html, d.html, "{style:?}");
        }
    }
}

/// It is decided after a moment, and the program can end before that.
#[tokio::test]
async fn what_was_heard_before_the_end_counts_afterwards() {
    for style in STYLES {
        let mut b = bench(style).await;
        let mut d = empty(&b).await;
        save(&b, &mut d).await;
        let m = uploaded(&mut b, d.id).await;
        let s = b.session.clone();
        // As long as this is held, nobody decides.
        let order = s.writing.order.lock().await;
        continued(&b.server, &m, "At three?");
        b.until("it is heard of", || async {
            s.store.note(None, "drafts_lost").await.unwrap().is_some()
        })
        .await;
        b.restart().await;
        drop(order);
        b.until("the old version is gone", || async {
            b.session.store.draft(d.id).await.is_err()
        })
        .await;
        quiet(&b).await;
        let all = drafts_of(&b.server);
        assert!(
            all.len() == 1 && all[0].contains("At three?"),
            "{style:?} {all:?}"
        );
        let note = b.session.store.note(None, "drafts_lost").await.unwrap();
        assert_eq!(note, None, "{style:?}");
    }
}

#[tokio::test]
async fn in_the_trash_of_another_device_it_can_still_be_found() {
    for style in STYLES {
        let mut b = bench(style).await;
        let mut d = empty(&b).await;
        save(&b, &mut d).await;
        let m = uploaded(&mut b, d.id).await;
        b.server.move_to(m.id, "Trash");
        let trash = b.role(MailboxRole::Trash);
        b.until("it is shown in the trash", || async {
            b.list(trash.clone()).await.len() == 1
        })
        .await;
        quiet(&b).await;
        assert_eq!(b.server.messages("Trash").len(), 1, "{style:?}");
        assert_eq!(drafts_of(&b.server), [""; 0]);
        assert_eq!(b.list(trash).await.len(), 1);
    }
}
