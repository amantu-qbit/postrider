//! The copy on the server, on both styles of server, and with other devices.

mod elsewhere;
mod sealed;

use super::*;
use crate::testing::Bench;
use crate::testing::server::{Call, FakeServer, Fault, Style};
use crate::writing::testing::{
    empty, field, head, idle, paste, person, quiet, raw_of, save, stored, uploaded,
};
use crate::writing::{draft_detach, draft_discard};
use pr_store::AccountSettings;
use pr_types::api::{AppEvent, DetachReq, Draft, DraftRef};
use pr_types::{ErrorKind, Flags};

const STYLES: [Style; 2] = [Style::Folders, Style::Labels];

async fn bench(style: Style) -> Bench {
    Bench::new(FakeServer::new(style)).await
}

/// Changes the text, as often as this is called to another one.
async fn write(b: &Bench, d: &mut Draft, text: &str) {
    d.html = format!("<div>{text}</div>");
    save(b, d).await;
}

fn drafts_of(server: &FakeServer) -> Vec<String> {
    server
        .messages("Drafts")
        .iter()
        .map(|m| raw_of(server, m))
        .collect()
}

#[tokio::test]
async fn another_program_can_go_on_with_it() {
    for style in STYLES {
        // An old server does not say where it has put a message.
        for silent in [false, true] {
            let server = FakeServer::new(style).with(|o| o.silent_moves = silent);
            let mut b = Bench::new(server).await;
            let mut d = empty(&b).await;
            d.cc = vec![person("Cid", "cid@example.org")];
            d.bcc = vec![person("Dora", "dora@example.org")];
            paste(&b, &d, "plan.txt", b"the plan").await;
            assert!(!save(&b, &mut d).await.on_server);
            let first = uploaded(&mut b, d.id).await;
            assert_eq!(first.flags, Flags::DRAFT | Flags::SEEN, "{style:?}");
            let raw = raw_of(&b.server, &first);
            let h = head(&raw);
            for (name, want) in [
                ("To", "Ann <ann@example.org>"),
                ("Cc", "Cid <cid@example.org>"),
                ("Bcc", "Dora <dora@example.org>"),
                ("Subject", "Lunch"),
            ] {
                assert_eq!(field(&h, name), Some(want), "{h}");
            }
            assert!(
                raw.contains("At <b>one</b>?") && raw.contains("plan.txt"),
                "{raw}"
            );
            let told = |e: &AppEvent| match e {
                AppEvent::DraftChanged {
                    draft_id,
                    gone: false,
                } if *draft_id == d.id => Some(()),
                _ => None,
            };
            // Everything before this was thrown away while the bench settled.
            write(&b, &mut d.clone(), "At two?").await;
            b.event("the new version is there", told).await;
            b.settled().await;
            let all = b.server.messages("Drafts");
            assert_eq!(all.len(), 1, "{all:?}");
            assert_ne!(
                all[0].message_id, first.message_id,
                "a new version is a new message"
            );
            assert!(raw_of(&b.server, &all[0]).contains("At two?"));
            // It is a draft, and not a message that somebody has got.
            assert_eq!(b.list(b.role(pr_types::MailboxRole::Drafts)).await.len(), 1);
        }
    }
}

#[tokio::test]
async fn not_every_word_is_uploaded() {
    let mut b = bench(Style::Folders).await;
    let mut d = empty(&b).await;
    let before = b.server.count(Call::Apply);
    let started = Instant::now();
    for n in 0..20 {
        write(&b, &mut d, &format!("word {n}")).await;
    }
    // On a slow machine, the words are so far apart that some of them do count as a pause.
    let pauses = started.elapsed().as_millis() / b.session.pace(QUIET).as_millis().max(1);
    let raw = uploaded(&mut b, d.id).await;
    assert!(raw_of(&b.server, &raw).contains("word 19"));
    quiet(&b).await;
    let uploads = b.server.count(Call::Apply) - before;
    assert!(
        uploads as u128 <= 5 + pauses,
        "{uploads} for one sentence with {pauses} pauses"
    );
}

#[tokio::test]
async fn somebody_who_never_pauses_is_safe_too() {
    let b = bench(Style::Folders).await;
    let mut d = empty(&b).await;
    let started = Instant::now();
    let mut n = 0;
    // The interface saves once a second at most. If building takes longer, every message is outdated before it is
    // complete, until the next version waits for one, and the account has to fetch it before that one is saved.
    while drafts_of(&b.server).is_empty() {
        n += 1;
        write(&b, &mut d, &format!("word {n}")).await;
        tokio::time::sleep(b.session.pace(Duration::from_secs(1))).await;
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "nothing is uploaded while somebody types"
        );
    }
    assert_eq!(stored(&b, d.id).await.html, format!("<div>word {n}</div>"));
}

#[tokio::test]
async fn files_alone_are_a_change() {
    for style in STYLES {
        let mut b = bench(style).await;
        let mut d = empty(&b).await;
        save(&b, &mut d).await;
        let first = uploaded(&mut b, d.id).await;
        let a = paste(&b, &d, "plan.txt", b"x").await.id;
        b.until("the file is there", || async {
            let all = drafts_of(&b.server);
            all.len() == 1 && all[0].contains("plan.txt")
        })
        .await;
        draft_detach(
            &b.session,
            DetachReq {
                draft_id: d.id,
                attachment_id: a,
            },
        )
        .await
        .unwrap();
        b.until("the file is gone again", || async {
            let all = drafts_of(&b.server);
            all.len() == 1 && !all[0].contains("plan.txt")
        })
        .await;
        assert_ne!(uploaded(&mut b, d.id).await.message_id, first.message_id);
    }
}

#[tokio::test]
async fn switching_encryption_on_takes_the_readable_copy_away() {
    for style in STYLES {
        let mut b = bench(style).await;
        let mut d = empty(&b).await;
        save(&b, &mut d).await;
        uploaded(&mut b, d.id).await;
        d.encrypt = true;
        save(&b, &mut d).await;
        b.until("the copy is gone", || async {
            drafts_of(&b.server).is_empty()
        })
        .await;
        quiet(&b).await;
        // There is no key for a copy that only the user could read.
        write(&b, &mut d, "still secret").await;
        quiet(&b).await;
        assert_eq!(drafts_of(&b.server), [""; 0], "{style:?}");
        assert!(!stored(&b, d.id).await.on_server);
        d.encrypt = false;
        save(&b, &mut d).await;
        let raw = uploaded(&mut b, d.id).await;
        assert!(raw_of(&b.server, &raw).contains("still secret"));
    }
}

#[tokio::test]
async fn also_if_the_copy_is_on_its_way() {
    for style in STYLES {
        let b = bench(style).await;
        let gate = Arc::new(Notify::new());
        b.server.fault(Call::Apply, Fault::Hold(gate.clone()));
        let before = b.server.count(Call::Apply);
        let mut d = empty(&b).await;
        write(&b, &mut d, "readable").await;
        b.until("it is on its way", || async {
            b.server.count(Call::Apply) > before
        })
        .await;
        d.encrypt = true;
        write(&b, &mut d, "secret").await;
        gate.notify_one();
        b.until("it is taken back", || async {
            b.server.count(Call::Apply) > before + 1
        })
        .await;
        quiet(&b).await;
        assert_eq!(drafts_of(&b.server), [""; 0], "{style:?}");
    }
}

#[tokio::test]
async fn without_a_connection_the_last_version_follows() {
    for style in STYLES {
        let mut b = bench(style).await;
        let mut d = empty(&b).await;
        save(&b, &mut d).await;
        uploaded(&mut b, d.id).await;
        b.server.offline(true);
        for n in 0..5 {
            write(&b, &mut d, &format!("offline {n}")).await;
            tokio::time::sleep(Duration::from_millis(60)).await;
        }
        let mut other = empty(&b).await;
        write(&b, &mut other, "another").await;
        let mut gone = empty(&b).await;
        write(&b, &mut gone, "for nothing").await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        draft_discard(&b.session, DraftRef { draft_id: gone.id })
            .await
            .unwrap();
        b.server.heal();
        uploaded(&mut b, d.id).await;
        uploaded(&mut b, other.id).await;
        let mut all = drafts_of(&b.server);
        all.sort_by_key(|m| !m.contains("offline 4"));
        assert!(
            all.len() == 2 && all[0].contains("offline 4") && all[1].contains("another"),
            "{all:?}"
        );
    }
}

#[tokio::test]
async fn a_lost_answer_makes_no_second_copy() {
    for style in STYLES {
        let mut b = bench(style).await;
        let mut d = empty(&b).await;
        for (n, kind) in [ErrorKind::Network, ErrorKind::Timeout, ErrorKind::Protocol]
            .into_iter()
            .enumerate()
        {
            b.server.fault(
                Call::Apply,
                if n == 1 {
                    Fault::Before(kind)
                } else {
                    Fault::After(kind)
                },
            );
            write(&b, &mut d, &format!("version {n}")).await;
            b.until("it is there", || async {
                drafts_of(&b.server)
                    .iter()
                    .any(|m| m.contains(&format!("version {n}")))
            })
            .await;
            uploaded(&mut b, d.id).await;
            assert_eq!(drafts_of(&b.server).len(), 1, "{style:?} {kind:?}");
        }
    }
}

#[tokio::test]
async fn a_refused_copy_is_not_sent_again_and_again() {
    let mut b = bench(Style::Folders).await;
    let mut d = empty(&b).await;
    b.server.fault(Call::Apply, Fault::Before(ErrorKind::Quota));
    let before = b.server.count(Call::Apply);
    save(&b, &mut d).await;
    b.until("it was refused", || async {
        b.server.count(Call::Apply) > before
    })
    .await;
    quiet(&b).await;
    assert_eq!(b.server.count(Call::Apply), before + 1);
    let now = stored(&b, d.id).await;
    assert!(!now.on_server);
    let is_shown = super::elsewhere::is_being_written(&b.session, &now).await;
    assert!(is_shown.unwrap(), "nobody else has done away with it");
    write(&b, &mut d, "shorter").await;
    uploaded(&mut b, d.id).await;
    assert_eq!(drafts_of(&b.server).len(), 1);
}

#[tokio::test]
async fn what_waits_at_the_end_follows_at_the_next_start() {
    for style in STYLES {
        // Killed before it was queued, after that, and after an orderly end.
        for step in 0..3 {
            let mut b = bench(style).await;
            let mut d = empty(&b).await;
            b.server.offline(step == 1);
            paste(&b, &d, "plan.txt", b"the plan").await;
            write(&b, &mut d, "to be continued").await;
            match step {
                1 => tokio::time::sleep(Duration::from_millis(100)).await,
                2 => {
                    let started = Instant::now();
                    finish(&b.session).await;
                    assert!(started.elapsed() < Duration::from_secs(5));
                    assert!(b.session.store.draft_uploads().await.unwrap().is_empty());
                }
                _ => {}
            }
            b.server.heal();
            b.restart().await;
            let m = uploaded(&mut b, d.id).await;
            let raw = raw_of(&b.server, &m);
            assert!(
                raw.contains("to be continued") && raw.contains("plan.txt"),
                "{style:?} {step}"
            );
            assert_eq!(drafts_of(&b.server).len(), 1, "{style:?} {step}");
        }
    }
}

#[tokio::test]
async fn accounts_that_have_no_drafts_keep_them_here() {
    let b = idle().await;
    let caps = pr_types::ProviderCaps {
        drop_box: true,
        ..Default::default()
    };
    let settings = AccountSettings {
        caps: Some(caps),
        ..AccountSettings::default()
    };
    b.session
        .store
        .update_account(b.id, settings)
        .await
        .unwrap();
    let running = tokio::spawn(run(b.session.clone()));
    let mut d = empty(&b).await;
    save(&b, &mut d).await;
    quiet(&b).await;
    assert!(!stored(&b, d.id).await.on_server);
    assert_eq!(b.session.store.draft_uploads().await.unwrap(), []);
    assert_eq!(b.list(b.role(pr_types::MailboxRole::Drafts)).await.len(), 1);
    // Switching encryption on and off, and throwing it away, work as everywhere.
    (d.encrypt, d.html) = (true, "<div>x</div>".into());
    save(&b, &mut d).await;
    draft_discard(&b.session, DraftRef { draft_id: d.id })
        .await
        .unwrap();
    assert!(
        b.list(b.role(pr_types::MailboxRole::Drafts))
            .await
            .is_empty()
    );
    running.abort();
}

#[tokio::test]
async fn a_server_without_a_mailbox_for_drafts_gets_one() {
    for style in STYLES {
        let server = FakeServer::new(style);
        server.drop_mailbox("Drafts");
        let mut b = Bench::new(server).await;
        let mut d = empty(&b).await;
        save(&b, &mut d).await;
        uploaded(&mut b, d.id).await;
        assert_eq!(drafts_of(&b.server).len(), 1);
    }
}

#[tokio::test]
async fn an_account_that_is_off_waits() {
    let mut b = bench(Style::Folders).await;
    let theirs = FakeServer::new(Style::Labels);
    let other = b.add_account("other@example.com", &theirs).await;
    let on = |enabled| AccountSettings {
        enabled: Some(enabled),
        ..AccountSettings::default()
    };
    b.session
        .store
        .update_account(other, on(false))
        .await
        .unwrap();
    let me = b
        .session
        .store
        .account(other)
        .await
        .unwrap()
        .identities
        .remove(0)
        .id;
    let mut d = Draft {
        account_id: other,
        identity_id: me,
        ..empty(&b).await
    };
    save(&b, &mut d).await;
    let mut mine = empty(&b).await;
    save(&b, &mut mine).await;
    uploaded(&mut b, mine.id).await;
    quiet(&b).await;
    assert_eq!(b.session.store.draft_uploads().await.unwrap().len(), 1);
    b.session
        .store
        .update_account(other, on(true))
        .await
        .unwrap();
    b.session.send(AppEvent::AccountsChanged);
    b.until("it is there", || async { drafts_of(&theirs).len() == 1 })
        .await;
}

// ── When ──

#[test]
fn when_a_version_is_due() {
    let start = Instant::now();
    let at = |s: u64| start + Duration::from_secs(s);
    let due = |p: &Progress| p.due(at(1000), |d| d).duration_since(start).as_secs();
    let p = Progress::default();
    assert_eq!(due(&p), 1000, "left over from the last time");
    let queued = Progress {
        queued: Some((at(999), 0)),
        ..p.clone()
    };
    assert_eq!(due(&queued), 1004, "the store wants it once more");
    let changed = |first, last| Progress {
        changed: Some((at(first), at(last))),
        ..Progress::default()
    };
    assert_eq!(due(&changed(10, 10)), 15);
    assert_eq!(due(&changed(10, 30)), 35);
    assert_eq!(due(&changed(10, 39)), 40, "somebody keeps typing");
    let not_fetched = Progress {
        queued: Some((at(9), 0)),
        is_news: true,
        ..changed(10, 39)
    };
    assert_eq!(due(&not_fetched), 15, "and the account was busy");
    let large = |size| Progress {
        queued: Some((at(100), size)),
        ..changed(110, 110)
    };
    assert_eq!(due(&large(5_000)), 115);
    assert_eq!(due(&large(27_000_000)), 370, "a file of 20 MB");
    assert_eq!(due(&large(1_000_000_000)), 700);
    let failed = |failures| Progress {
        failures,
        ..changed(10, 10)
    };
    assert_eq!(
        [1, 2, 3, 4, 5, 6, 40].map(|n| due(&failed(n))),
        [70, 130, 250, 490, 610, 610, 610]
    );
}

#[tokio::test]
async fn a_draft_that_changes_while_it_is_uploaded_is_uploaded_again() {
    let u = Uploads::default();
    let id = DraftId(1);
    u.touch(id);
    let began = Instant::now();
    u.done(id, began, Some(10));
    assert!(u.progress(id).changed.is_none() && u.news() == [id]);
    u.touch(id);
    let began = Instant::now();
    tokio::time::sleep(Duration::from_millis(2)).await;
    u.touch(id);
    u.done(id, began, Some(10));
    let p = u.progress(id);
    assert!(
        p.changed
            .is_some_and(|(first, last)| first == last && first > began)
    );
    u.failed(id);
    assert_eq!(u.progress(id).failures, 1);
    u.touch(id);
    assert_eq!(
        u.progress(id).failures,
        0,
        "it is another draft now, and may work"
    );
    u.forget(id);
    assert!(u.progress(id).changed.is_none() && u.news().is_empty());
    for n in 0..2 * MOST as i64 {
        u.done(DraftId(n), began, Some(1));
        u.touch(DraftId(5));
    }
    assert!(lock(&u.drafts).len() <= MOST + 1);
}

#[tokio::test]
async fn an_empty_session_does_nothing() {
    let b = idle().await;
    assert_eq!(round(&b.session).await.unwrap(), None);
    finish(&b.session).await;
}
