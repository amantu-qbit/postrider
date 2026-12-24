mod searching;

use super::*;
use crate::testing::server::{Call, FakeServer, Fault, Style, mail};
use crate::testing::{Bench, INBOX};
use pr_store::MailboxSettings;
use pr_types::api::AppEvent;
use pr_types::{ErrorKind, MailboxId, Timestamp};
use tokio::sync::Notify;

pub(crate) const BOTH: [Style; 2] = [Style::Folders, Style::Labels];
pub(crate) const LONG_AGO: Timestamp = 1_790_000_000;

pub(crate) fn letter(n: impl std::fmt::Display) -> bytes::Bytes {
    mail(
        "Ann Example <ann@example.org>",
        &format!("Letter {n}"),
        &format!("This is the text of {n}."),
    )
}

pub(crate) fn with_letters(style: Style, mailbox: &str, n: u32) -> FakeServer {
    let server = FakeServer::new(style);
    for i in 0..n {
        server.deliver_at(mailbox, letter(i), LONG_AGO + i64::from(i) * 60);
    }
    server
}

async fn page(b: &Bench, view: &View, offset: u32) -> ThreadPage {
    list(
        &b.session,
        ListReq {
            view: view.clone(),
            offset,
            limit: 50,
            preview: false,
        },
    )
    .await
    .unwrap()
}
async fn coverage(b: &Bench, view: &View) -> Coverage {
    page(b, view, 0).await.coverage
}
/// The beginning of the list, once nothing more is on its way.
async fn finished(b: &mut Bench, view: &View) -> ThreadPage {
    loop {
        let page = page(b, view, 0).await;
        if page.coverage != Coverage::Loading {
            return page;
        }
        changed(b).await;
    }
}

/// The next time that somebody should look at the lists again, and why.
pub(crate) async fn changed(b: &mut Bench) -> Option<ErrorKind> {
    b.event("the coverage has changed", |e| match e {
        AppEvent::CoverageChanged { error, .. } => Some(error.as_ref().map(|e| e.kind)),
        _ => None,
    })
    .await
}

pub(crate) async fn mailbox(b: &Bench, name: &str) -> MailboxId {
    let all = b.session.store.stored_mailboxes(b.id).await.unwrap();
    all.into_iter()
        .find(|m| m.remote.remote_id == name)
        .unwrap_or_else(|| panic!("no mailbox {name}"))
        .id
}

/// The user does not want to keep this mailbox on this device.
pub(crate) async fn send_away(b: &mut Bench, name: &str) -> View {
    let id = mailbox(b, name).await;
    let off = MailboxSettings {
        synced: Some(false),
        ..MailboxSettings::default()
    };
    b.session.tell(
        b.session
            .store
            .set_mailbox_settings(id, off)
            .await
            .unwrap()
            .1,
    );
    b.account().selection_changed();
    // The worker takes note of this before it does anything else.
    b.server.deliver("INBOX", letter("probe"));
    b.until("the probe is here", async || {
        b.row("Letter probe")
            .await
            .is_some_and(|r| !r.snippet.is_empty())
    })
    .await;
    View::Mailbox { mailbox_id: id }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_list_says_that_older_mail_is_on_its_way() {
    for style in BOTH {
        let gate = Arc::new(Notify::new());
        let server = with_letters(style, "INBOX", 130);
        server.fault(Call::Backfill, Fault::Hold(gate.clone()));
        let mut b = Bench::idle(server).await;
        b.session.begin().await.unwrap();
        b.until("the newest are here", async || {
            page(&b, &INBOX, 0).await.total >= 50
        })
        .await;
        assert_eq!(coverage(&b, &INBOX).await, Coverage::Loading, "{style:?}");
        // Lists without a server are never incomplete.
        assert_eq!(
            coverage(&b, &View::Snoozed { account_id: None }).await,
            Coverage::Complete
        );
        gate.notify_one();
        while coverage(&b, &INBOX).await != Coverage::Complete {
            assert_eq!(changed(&mut b).await, None, "{style:?}");
        }
        let page = page(&b, &INBOX, 0).await;
        assert_eq!((page.total, page.items.len()), (130, 50));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_list_warns_of_files_that_are_more_than_they_seem() {
    let file = |mime, name| {
        format!("--x\r\nContent-Type: {mime}\r\nContent-Disposition: attachment{name}\r\n\r\n1\r\n")
    };
    let (good, bad) = (
        file("application/pdf", ""),
        file("application/octet-stream", "; filename=\"plan.pdf.exe\""),
    );
    let head = "From: ann@example.com\r\nMessage-ID: <f@example.com>\r\nSubject: Files\r\nMIME-Version: 1.0\r\n\
                Content-Type: multipart/mixed; boundary=x\r\n\r\n--x\r\n\r\nTwo files\r\n";
    let server = FakeServer::new(Style::Folders);
    server.deliver("INBOX", format!("{head}{good}{bad}--x--\r\n"));
    let b = Bench::new(server).await;
    b.until("the files are known", async || {
        page(&b, &INBOX, 0)
            .await
            .items
            .iter()
            .any(|r| r.attachment_count == 2)
    })
    .await;
    let files: Vec<_> = page(&b, &INBOX, 0).await.items.remove(0).attachments;
    let files: Vec<_> = files
        .iter()
        .map(|a| (a.name.as_str(), a.dangerous))
        .collect();
    assert_eq!(
        files,
        [("attachment.pdf", false), ("plan.pdf.exe", true)],
        "one of them has no name"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_account_is_not_empty_but_unknown() {
    for style in BOTH {
        let server = with_letters(style, "INBOX", 1);
        let gate = Arc::new(Notify::new());
        server.fault(Call::Verify, Fault::Hold(gate.clone()));
        let mut b = Bench::idle(server).await;
        b.session.begin().await.unwrap();
        b.until("it connects", async || b.server.count(Call::Verify) == 1)
            .await;
        assert_eq!(coverage(&b, &INBOX).await, Coverage::Loading, "{style:?}");
        b.server.offline(true);
        b.session
            .start_account(b.session.store.account(b.id).await.unwrap())
            .await
            .unwrap();
        assert_eq!(changed(&mut b).await, Some(ErrorKind::Network));
        let page = page(&b, &INBOX, 0).await;
        assert_eq!((page.total, page.coverage), (0, Coverage::Partial));
        b.server.offline(false);
        b.account().wake();
        b.until("it is complete", async || {
            coverage(&b, &INBOX).await == Coverage::Complete
        })
        .await;
        assert_eq!(b.inbox().await, ["Letter 0"]);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_a_connection_nothing_is_on_its_way() {
    for style in BOTH {
        let gate = Arc::new(Notify::new());
        let server = with_letters(style, "INBOX", 200);
        server.fault(Call::Backfill, Fault::Hold(gate.clone()));
        let mut b = Bench::idle(server).await;
        b.session.begin().await.unwrap();
        b.until("the newest are here", async || {
            page(&b, &INBOX, 0).await.total >= 50
        })
        .await;
        assert_eq!(coverage(&b, &INBOX).await, Coverage::Loading, "{style:?}");
        b.server.offline(true);
        gate.notify_one();
        assert_eq!(changed(&mut b).await, Some(ErrorKind::Network));
        for _ in 0..20 {
            assert_eq!(
                coverage(&b, &INBOX).await,
                Coverage::Partial,
                "{style:?}: trying again proves nothing"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        b.server.offline(false);
        b.account().wake();
        b.until("it goes on", async || {
            coverage(&b, &INBOX).await != Coverage::Partial
        })
        .await;
        b.until("it is complete", async || {
            coverage(&b, &INBOX).await == Coverage::Complete
        })
        .await;
        assert_eq!(page(&b, &INBOX, 0).await.total, 200);

        // The account is switched off before the rest has come.
        for i in 200..400 {
            b.server.deliver_at("Archive", letter(i), LONG_AGO + i);
        }
        b.server.offline(true);
        let off = pr_store::AccountSettings {
            enabled: Some(false),
            ..Default::default()
        };
        b.session
            .start_account(b.session.store.update_account(b.id, off).await.unwrap())
            .await
            .unwrap();
        b.session
            .store
            .reset_scope(
                b.id,
                if style == Style::Folders {
                    "Archive"
                } else {
                    "account"
                },
            )
            .await
            .unwrap();
        let archive = b.role(MailboxRole::Archive);
        assert_eq!(coverage(&b, &archive).await, Coverage::Partial, "{style:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mailbox_the_server_does_not_give_away_is_partial_and_the_others_are_not() {
    let server = with_letters(Style::Folders, "INBOX", 120);
    (0..200).for_each(|_| server.fault(Call::Backfill, Fault::Before(ErrorKind::Internal)));
    let mut b = Bench::idle(server).await;
    b.session.begin().await.unwrap();
    b.until("the newest are here", async || {
        page(&b, &INBOX, 0).await.total >= 50
    })
    .await;
    b.until("it has been refused", async || {
        coverage(&b, &INBOX).await == Coverage::Partial
    })
    .await;
    assert_eq!(changed(&mut b).await, Some(ErrorKind::Internal));
    assert!(b.account().is_online());
    b.server.heal();
    b.until("it is complete", async || {
        coverage(&b, &INBOX).await == Coverage::Complete
    })
    .await;
    let everything = View::All { account_id: None };
    b.until("everything is", async || {
        coverage(&b, &everything).await == Coverage::Complete
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_list_of_several_accounts_waits_for_the_slowest() {
    let mut b = Bench::new(with_letters(Style::Folders, "INBOX", 2)).await;
    assert_eq!(coverage(&b, &INBOX).await, Coverage::Complete);
    let other = with_letters(Style::Labels, "INBOX", 120);
    let gate = Arc::new(Notify::new());
    other.fault(Call::Backfill, Fault::Hold(gate.clone()));
    let id = b.add_account("other@example.com", &other).await;
    let of = |id| View::Role {
        role: MailboxRole::Inbox,
        account_id: Some(id),
        category: None,
    };
    b.until("the newest are here", async || {
        page(&b, &INBOX, 0).await.total >= 52
    })
    .await;
    assert_eq!(coverage(&b, &INBOX).await, Coverage::Loading);
    assert_eq!(coverage(&b, &of(b.id)).await, Coverage::Complete);
    other.offline(true);
    gate.notify_one();
    assert_eq!(changed(&mut b).await, Some(ErrorKind::Network));
    assert_eq!(coverage(&b, &INBOX).await, Coverage::Partial);
    assert_eq!(coverage(&b, &of(b.id)).await, Coverage::Complete);
    b.session.stop_account(id).await;
    assert_eq!(
        coverage(&b, &INBOX).await,
        Coverage::Partial,
        "an account that is not there does not go on"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn looking_at_a_mailbox_brings_it_up_to_date_once() {
    // Nothing is announced, and nobody asks for an hour.
    let server = FakeServer::new(Style::Folders)
        .with(|o| (o.push, o.poll) = (false, Duration::from_secs(3600 * 24)));
    let b = Bench::new(server).await;
    let work = View::Mailbox {
        mailbox_id: mailbox(&b, "Work").await,
    };
    b.server.deliver("Work", letter(1));
    let preview = ListReq {
        view: work.clone(),
        offset: 0,
        limit: 50,
        preview: true,
    };
    assert_eq!(list(&b.session, preview).await.unwrap().total, 0);
    page(&b, &work, 50).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        b.list(work.clone()).await.len(),
        0,
        "only whoever looks at the beginning wants news"
    );
    assert_eq!(
        page(&b, &work, 0).await.total,
        0,
        "the list does not wait for it"
    );
    b.until("the letter is here", async || {
        page(&b, &work, 0).await.total == 1
    })
    .await;
    // Refreshing does not lead to more questions than a few.
    let before = b.server.count(Call::Changed);
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(500) {
        page(&b, &work, 0).await;
        tokio::task::yield_now().await;
    }
    // At most every 30 s, which are 150 ms here. The inbox is asked as well, every other minute.
    let most = 3 + start.elapsed().as_millis() as usize / 100;
    let asked = b.server.count(Call::Changed) - before;
    assert!(asked <= most, "asked {asked} times instead of {most}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mailbox_that_is_not_kept_here_is_fetched_page_by_page() {
    for style in BOTH {
        let mut b = Bench::new(FakeServer::new(style)).await;
        let work = send_away(&mut b, "Work").await;
        for i in 0..130 {
            b.server.deliver_at("Work", letter(i), LONG_AGO + i * 60);
        }
        assert_eq!(coverage(&b, &work).await, Coverage::Loading, "{style:?}");
        let first = finished(&mut b, &work).await;
        assert_eq!(first.items[0].subject, "Letter 129", "{style:?}");
        assert_eq!(
            (first.total, first.coverage),
            (100, Coverage::Partial),
            "{style:?}: there is more"
        );
        // The user has scrolled to the end.
        assert_eq!(page(&b, &work, 50).await.coverage, Coverage::Loading);
        let all = finished(&mut b, &work).await;
        assert_eq!(
            (all.total, all.coverage),
            (130, Coverage::Complete),
            "{style:?}"
        );
        assert_eq!(page(&b, &work, 100).await.items.len(), 30);
        // Lists of everything do not ask for a hundred mailboxes.
        let asked = b.server.count(Call::Search);
        let everything = View::All { account_id: None };
        assert_eq!(coverage(&b, &everything).await, Coverage::Partial);
        assert_eq!(b.server.count(Call::Search), asked);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_mailbox_is_called_complete_before_it_is() {
    for style in BOTH {
        let mut b = Bench::new(FakeServer::new(style)).await;
        let work = send_away(&mut b, "Work").await;
        for n in 1..=12 {
            b.server.deliver("Work", letter(n));
            // Whoever reads the list again and again meets the moment in which the answer comes.
            let mut seen = page(&b, &work, 0).await;
            while seen.coverage == Coverage::Loading {
                seen = page(&b, &work, 0).await;
            }
            assert_eq!(
                (seen.total, seen.coverage),
                (n, Coverage::Complete),
                "{style:?}"
            );
            // After a minute it is asked again.
            page(&b, &INBOX, 0).await;
            tokio::time::sleep(Duration::from_millis(350)).await;
        }
    }
}
