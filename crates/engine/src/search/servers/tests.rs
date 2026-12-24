mod mailboxes;

use super::*;
use crate::account::Link;
use crate::lists::tests::{BOTH, LONG_AGO, changed, letter, mailbox, send_away, with_letters};
use crate::testing::server::{Call, FakeServer, Fault, Style};
use crate::testing::{Bench, one_of_several};
use async_trait::async_trait;
use pr_types::api::AppEvent;
use pr_types::*;
use tokio::io::AsyncWrite;
use tokio::sync::{Notify, mpsc};

const QUERY: &str = "text";

/// What `threads.list` does for a query, except for asking the index.
async fn search(b: &Bench, query: &str) -> Reply {
    look(
        &b.session,
        &View::Search {
            query: query.into(),
            account_id: None,
        },
    );
    ask(
        &b.session,
        &b.account(),
        &What::query(query),
        Moment {
            opened: true,
            at_end: false,
        },
    )
    .await
}
async fn go_on(b: &Bench, query: &str) -> Reply {
    ask(
        &b.session,
        &b.account(),
        &What::query(query),
        Moment {
            opened: false,
            at_end: true,
        },
    )
    .await
}
/// The user looks at something else.
fn go_away(b: &Bench) {
    look(&b.session, &crate::testing::INBOX);
}

async fn found(b: &Bench, query: &str) -> Vec<String> {
    let mut out = Vec::new();
    for id in hits(&b.session, &What::query(query), None) {
        out.push(b.session.store.message(id).await.unwrap().headers.subject);
    }
    out.sort();
    out
}

/// Until the server has answered, or cannot. Others report changes as well.
async fn answered(b: &mut Bench, query: &str) -> Reply {
    loop {
        match search(b, query).await {
            Reply::Coming => assert_eq!(changed(b).await, None),
            reply => return reply,
        }
    }
}
/// Until there is an answer after all.
async fn complete(b: &Bench, query: &str) {
    b.until("there is an answer", async || {
        search(b, query).await == Reply::Complete
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_finds_what_is_not_here() {
    for style in BOTH {
        let mut b = Bench::new(FakeServer::new(style)).await;
        send_away(&mut b, "Work").await;
        b.server.deliver_at("Work", letter(1), LONG_AGO);
        assert!(b.row("Letter 1").await.is_none(), "{style:?}");
        assert_eq!(search(&b, QUERY).await, Reply::Coming);
        assert_eq!(answered(&mut b, QUERY).await, Reply::Complete, "{style:?}");
        assert_eq!(found(&b, QUERY).await, ["Letter 1", "Letter probe"]);
        assert_eq!(found(&b, "something else").await, [""; 0]);
        // It is old mail, so nobody is told about it.
        let new = b.session.store.arrivals(b.id, 10).await.unwrap();
        assert!(
            new.iter().all(|a| a.headers.subject != "Letter 1"),
            "{new:?}"
        );
        // What was found is a message like any other, in its mailbox.
        let work = b
            .list(View::Mailbox {
                mailbox_id: mailbox(&b, "Work").await,
            })
            .await;
        assert!(
            work.iter()
                .any(|row| row.subject == "Letter 1" && row.message_count == 1),
            "{work:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn paging_asks_for_older_ones() {
    for style in BOTH {
        let mut b = Bench::new(FakeServer::new(style)).await;
        send_away(&mut b, "Work").await;
        for i in 0..430 {
            b.server.deliver_at("Work", letter(i), LONG_AGO + i * 60);
        }
        let all = b.server.subjects("INBOX").len() + 430;
        assert_eq!(answered(&mut b, QUERY).await, Reply::Partial, "{style:?}");
        assert_eq!(found(&b, QUERY).await.len(), 100);
        for expected in [200, 400, all] {
            assert_eq!(go_on(&b, QUERY).await, Reply::Coming);
            assert_eq!(
                go_on(&b, QUERY).await,
                Reply::Coming,
                "that is one question"
            );
            answered(&mut b, QUERY).await;
            assert_eq!(found(&b, QUERY).await.len(), expected, "{style:?}");
        }
        assert_eq!(go_on(&b, QUERY).await, Reply::Complete);
        assert_eq!(b.server.count(Call::Search), 4);
    }
}

/// Most servers can only be asked for things that all have to be true.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_thing_or_another_is_asked_for_one_by_one() {
    const EITHER: &str = "apple OR cherry";
    for style in BOTH {
        let mut b = Bench::new(FakeServer::new(style)).await;
        send_away(&mut b, "Work").await;
        for (name, at) in [("cherry", 0), ("banana", 1), ("cherry and apple", 2)] {
            b.server.deliver_at("Work", letter(name), LONG_AGO + at);
        }
        for i in 0..120 {
            b.server
                .deliver_at("Work", letter(format!("apple {i}")), LONG_AGO + 60 + i * 60);
        }
        // There are more of one of them.
        assert_eq!(answered(&mut b, EITHER).await, Reply::Partial, "{style:?}");
        let all = found(&b, EITHER).await;
        assert_eq!(all.len(), 102, "{style:?}: {all:?}");
        assert!(all.contains(&"Letter cherry".into()) && !all.contains(&"Letter banana".into()));
        assert_eq!(b.server.count(Call::Search), 2);
        assert_eq!(go_on(&b, EITHER).await, Reply::Coming);
        assert_eq!(answered(&mut b, EITHER).await, Reply::Complete);
        assert_eq!(found(&b, EITHER).await.len(), 122);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_good_answer_is_not_asked_for_again_until_something_changes() {
    let mut b = Bench::new(with_letters(Style::Folders, "INBOX", 3)).await;
    answered(&mut b, QUERY).await;
    let asked = Instant::now();
    for _ in 0..5 {
        go_away(&b);
        let reply = search(&b, QUERY).await;
        // Ten minutes are three seconds here.
        if asked.elapsed() < Duration::from_secs(2) {
            assert_eq!(reply, Reply::Complete);
            assert_eq!(b.server.count(Call::Search), 1);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    b.until("the answer has become old", async || {
        search(&b, QUERY).await == Reply::Coming
    })
    .await;
    assert!(asked.elapsed() > Duration::from_secs(2));
    answered(&mut b, QUERY).await;

    let mut count = 3;
    loop {
        count += 1;
        let asked = Instant::now();
        b.server.deliver("INBOX", letter(count));
        b.until("it is here", async || {
            b.row(&format!("Letter {count}")).await.is_some()
        })
        .await;
        b.until("it is asked again", async || {
            search(&b, QUERY).await == Reply::Coming
        })
        .await;
        answered(&mut b, QUERY).await;
        assert_eq!(found(&b, QUERY).await.len(), count);
        // On a busy computer it can take so long that the answer has become old anyway.
        if asked.elapsed() < Duration::from_secs(3) {
            break;
        }
        assert!(count < 20, "news do not make a difference");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_query_ends_the_one_before() {
    for style in BOTH {
        let mut b = Bench::new(with_letters(style, "INBOX", 3)).await;
        let gate = Arc::new(Notify::new());
        b.server.fault(Call::Search, Fault::Hold(gate.clone()));
        assert_eq!(search(&b, "lett").await, Reply::Coming);
        b.until("the server is asked", async || {
            b.server.count(Call::Search) == 1
        })
        .await;
        assert_eq!(answered(&mut b, "letter").await, Reply::Complete);
        gate.notify_one();
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(
            found(&b, "lett").await,
            [""; 0],
            "{style:?}: nobody waits for this"
        );
        assert_eq!(found(&b, "letter").await.len(), 3);
        assert_eq!(b.server.count(Call::Search), 2);
        // Whoever goes back to it gets an answer.
        assert_eq!(answered(&mut b, "lett").await, Reply::Complete);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_answer_that_comes_late_is_kept_for_later() {
    for style in BOTH {
        let mut b = Bench::new(FakeServer::new(style)).await;
        send_away(&mut b, "Work").await;
        b.server.deliver_at("Work", letter(1), LONG_AGO);
        let gate = Arc::new(Notify::new());
        b.server.fault(Call::Search, Fault::Hold(gate.clone()));
        assert_eq!(search(&b, QUERY).await, Reply::Coming);
        go_away(&b);
        gate.notify_one();
        b.until("it is stored", async || found(&b, QUERY).await.len() == 2)
            .await;
        assert_eq!(answered(&mut b, QUERY).await, Reply::Complete, "{style:?}");
        assert_eq!(found(&b, QUERY).await, ["Letter 1", "Letter probe"]);
        assert_eq!(b.server.count(Call::Search), 1);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_error_ends_the_waiting() {
    use ErrorKind::*;
    for style in BOTH {
        for call in [Call::Search, Call::Fetch] {
            if (style, call) == (Style::Labels, Call::Fetch) {
                // This server reports the letter in a sync as well, and its text is fetched at any moment.
                continue;
            }
            for kind in [Internal, Unsupported, Auth, Network, StateExpired] {
                for fault in [Fault::Before(kind), Fault::After(kind)] {
                    let mut b = Bench::new(FakeServer::new(style)).await;
                    send_away(&mut b, "Work").await;
                    b.server.deliver_at("Work", letter(1), LONG_AGO);
                    b.server.fault(call, fault);
                    assert_eq!(search(&b, QUERY).await, Reply::Coming);
                    while changed(&mut b).await != Some(kind) {}
                    assert_ne!(
                        search(&b, QUERY).await,
                        Reply::Complete,
                        "{style:?} {call:?} {kind:?}"
                    );
                    // The user clicks on "Try again" sooner or later.
                    complete(&b, QUERY).await;
                    assert_eq!(found(&b, QUERY).await, ["Letter 1", "Letter probe"]);
                }
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_that_cannot_search_is_not_asked_over_and_over() {
    let b = Bench::new(with_letters(Style::Folders, "INBOX", 1)).await;
    (0..1000).for_each(|_| {
        b.server
            .fault(Call::Search, Fault::Before(ErrorKind::Unsupported))
    });
    let start = Instant::now();
    // The interface reads the list again after every event.
    b.until("it is asked now and then", async || {
        search(&b, QUERY).await;
        start.elapsed() > Duration::from_millis(1500) && b.server.count(Call::Search) >= 5
    })
    .await;
    // Pauses of 3, 6, 12, 24, 48 and then 60 seconds, which are 300 ms here.
    let most = 6 + start.elapsed().as_millis() as usize / 300;
    let asked = b.server.count(Call::Search);
    assert!(asked <= most, "{asked} times instead of {most}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_that_never_answers_is_given_up() {
    let mut b = Bench::new(with_letters(Style::Folders, "INBOX", 1)).await;
    b.server
        .fault(Call::Search, Fault::Hold(Arc::new(Notify::new())));
    assert_eq!(search(&b, QUERY).await, Reply::Coming);
    assert_eq!(changed(&mut b).await, Some(ErrorKind::Timeout));
    complete(&b, QUERY).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_question_that_was_lost_while_the_computer_was_asleep_is_asked_again_at_once() {
    let b = Bench::new(with_letters(Style::Folders, "INBOX", 2)).await;
    let mut words = ["letter", "text", "ann", "example", "message", "subject"].into_iter();
    let again = async || {
        let (word, asked) = (words.next().unwrap(), b.server.count(Call::Search));
        b.server
            .fault(Call::Search, Fault::Hold(Arc::new(Notify::new())));
        assert_eq!(search(&b, word).await, Reply::Coming);
        b.until("the server is asked", async || {
            b.server.count(Call::Search) > asked
        })
        .await;
        let start = Instant::now();
        b.account().wake();
        complete(&b, word).await;
        start.elapsed()
    };
    // Not only after the two minutes for which others are waited for. They are two seconds here.
    one_of_several(again, |took| *took < Duration::from_millis(1500)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn who_is_offline_is_asked_when_they_are_back_if_somebody_still_looks() {
    for style in BOTH {
        for stays in [true, false] {
            let mut b = Bench::new(with_letters(style, "INBOX", 2)).await;
            b.server.offline(true);
            b.until("it is offline", async || !b.account().is_online())
                .await;
            assert_eq!(search(&b, QUERY).await, Reply::Partial);
            assert_eq!(search(&b, QUERY).await, Reply::Partial);
            if !stays {
                go_away(&b);
            }
            // Its settings are changed in the meantime.
            b.session
                .start_account(b.session.store.account(b.id).await.unwrap())
                .await
                .unwrap();
            b.server.offline(false);
            b.account().wake();
            if stays {
                b.until("it has been asked", async || {
                    !found(&b, QUERY).await.is_empty()
                })
                .await;
                while search(&b, QUERY).await == Reply::Coming {
                    changed(&mut b).await;
                }
                assert_eq!(b.server.count(Call::Search), 1, "{style:?}");
            } else {
                b.until("it is back", async || b.account().is_online())
                    .await;
                tokio::time::sleep(Duration::from_millis(50)).await;
                assert_eq!(b.server.count(Call::Search), 0, "{style:?}");
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_search_that_is_cut_off_goes_on_with_the_new_connection() {
    let mut b = Bench::new(with_letters(Style::Folders, "INBOX", 2)).await;
    let gate = Arc::new(Notify::new());
    b.server.fault(Call::Search, Fault::Hold(gate.clone()));
    // What was held goes on although the server is offline, and fails with the next call.
    b.server
        .fault(Call::Search, Fault::Before(ErrorKind::Network));
    assert_eq!(search(&b, QUERY).await, Reply::Coming);
    b.server.offline(true);
    gate.notify_one();
    b.until("it is offline", async || !b.account().is_online())
        .await;
    while search(&b, QUERY).await == Reply::Coming {
        changed(&mut b).await;
    }
    b.server.heal();
    b.account().wake();
    b.until("it has been asked again", async || {
        found(&b, QUERY).await.len() == 2
    })
    .await;
}

/// Nobody watches a wheel turn until the connection is back.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_connection_that_is_lost_before_the_server_is_asked() {
    let mut b = Bench::new(with_letters(Style::Folders, "INBOX", 2)).await;
    b.server.offline(true);
    // The account says so a moment after it is offline.
    while changed(&mut b).await.is_none() {}
    // It was still there when the list was made.
    let (what, number) = (What::query(QUERY), 99);
    let job = Job {
        number,
        stop: CancellationToken::new(),
        waits: false,
    };
    b.session.search.servers.lock().latest(&what, b.id).job = Some(job);
    assert_eq!(search(&b, QUERY).await, Reply::Coming);
    let s = b.session.clone();
    tokio::spawn(
        Asking {
            s,
            account: b.id,
            what,
            limit: FIRST,
            seen: 0,
            number,
        }
        .run(),
    );
    while search(&b, QUERY).await == Reply::Coming {
        assert_eq!(changed(&mut b).await, None);
    }
    b.server.heal();
    b.account().wake();
    b.until("it has been asked", async || {
        found(&b, QUERY).await.len() == 2
    })
    .await;
    assert_eq!(answered(&mut b, QUERY).await, Reply::Complete);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_a_handful_of_servers_is_asked_at_a_time() {
    let b = Bench::new(FakeServer::new(Style::Folders)).await;
    let gate = Arc::new(Notify::new());
    let mut servers = vec![b.server.clone()];
    for i in 0..8 {
        let server = FakeServer::new(BOTH[i % 2]);
        b.add_account(&format!("{i}@example.com"), &server).await;
        servers.push(server);
    }
    b.until("all are online", async || {
        b.session.accounts().iter().all(|a| a.is_online())
    })
    .await;
    servers
        .iter()
        .for_each(|s| s.fault(Call::Search, Fault::Hold(gate.clone())));
    look(
        &b.session,
        &View::Search {
            query: QUERY.into(),
            account_id: None,
        },
    );
    let what = What::query(QUERY);
    for a in b.session.accounts() {
        assert_eq!(
            ask(&b.session, &a, &what, Moment::default()).await,
            Reply::Coming
        );
    }
    let asked = || servers.iter().map(|s| s.count(Call::Search)).sum::<usize>();
    b.until("the first ones are asked", async || asked() == AT_ONCE)
        .await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(asked(), AT_ONCE);
    let done = async || {
        gate.notify_waiters();
        let mut done = true;
        for a in b.session.accounts() {
            done &= ask(&b.session, &a, &what, Moment::default()).await == Reply::Complete;
        }
        done
    };
    b.until("all have answered", done).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_the_latest_questions_are_remembered() {
    let mut b = Bench::new(with_letters(Style::Folders, "INBOX", 1)).await;
    let query = |i| ["letter"].repeat(i + 1).join(" ");
    for i in 0..REMEMBERED + 5 {
        answered(&mut b, &query(i)).await;
    }
    assert_eq!(b.session.search.servers.lock().questions.len(), REMEMBERED);
    assert_eq!(found(&b, &query(0)).await, [""; 0]);
    assert_eq!(found(&b, &query(5)).await, ["Letter 0"]);
    assert_eq!(b.server.count(Call::Search), REMEMBERED + 5);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_session_can_end_while_a_server_is_asked() {
    for call in [Call::Search, Call::Fetch] {
        let mut b = Bench::new(FakeServer::new(Style::Folders)).await;
        send_away(&mut b, "Work").await;
        b.server.deliver_at("Work", letter(1), LONG_AGO);
        let before = b.server.count(call);
        b.server.fault(call, Fault::Hold(Arc::new(Notify::new())));
        search(&b, QUERY).await;
        b.until("it is asked", async || b.server.count(call) > before)
            .await;
        let restarted = tokio::time::timeout(Duration::from_secs(60), b.restart()).await;
        assert!(restarted.is_ok(), "{call:?} is waited for");
        complete(&b, QUERY).await;
    }
}

// ── A server that lies ──

/// Finds the same message many times, more than it was asked for, and some that do not exist; and
/// delivers messages that nobody has asked for.
struct Liar(FakeServer);

#[async_trait]
impl MailProvider for Liar {
    async fn search(&self, query: &RemoteQuery, limit: u32) -> Result<Vec<RemoteRef>> {
        let all = self.0.search(query, u32::MAX).await?;
        let ghosts = (0..limit).map(|i| match &all[0] {
            RemoteRef::Uid {
                mailbox,
                uidvalidity,
                ..
            } => RemoteRef::Uid {
                mailbox: mailbox.clone(),
                uidvalidity: *uidvalidity,
                uid: 1_000_000 + i,
            },
            RemoteRef::Id(_) => RemoteRef::Id(format!("M{}", 1_000_000 + i)),
        });
        let repeated = std::iter::repeat_n(&all[0], 40)
            .chain(all.iter().take(20))
            .cloned();
        Ok(repeated.chain(ghosts).chain(all.iter().cloned()).collect())
    }
    async fn fetch_messages(&self, refs: &[RemoteRef]) -> Result<Vec<RemoteMessage>> {
        let mut out = self.0.fetch_messages(refs).await?;
        out.extend(
            self.0
                .fetch_messages(&self.0.search(&RemoteQuery::default(), 1000).await?)
                .await?,
        );
        Ok(out)
    }
    async fn verify(&self) -> Result<ProviderCaps> {
        MailProvider::verify(&self.0).await
    }
    async fn list_mailboxes(&self) -> Result<Vec<RemoteMailbox>> {
        self.0.list_mailboxes().await
    }
    fn scopes(&self, m: &[RemoteMailbox]) -> Vec<SyncScope> {
        self.0.scopes(m)
    }
    async fn sync(&self, s: &SyncScope, c: &dyn SyncContext) -> Result<SyncReport> {
        self.0.sync(s, c).await
    }
    async fn backfill(&self, s: &SyncScope, c: &dyn SyncContext) -> Result<BackfillReport> {
        self.0.backfill(s, c).await
    }
    async fn watch(&self, s: &[SyncScope], tx: mpsc::Sender<RemoteSignal>) -> Result<()> {
        self.0.watch(s, tx).await
    }
    async fn fetch_content(
        &self,
        r: Vec<ContentRequest>,
        p: Priority,
        s: &dyn ContentSink,
    ) -> Result<()> {
        self.0.fetch_content(r, p, s).await
    }
    async fn fetch_raw(
        &self,
        r: &RemoteRef,
        p: Priority,
        o: &mut (dyn AsyncWrite + Send + Unpin),
    ) -> Result<u64> {
        self.0.fetch_raw(r, p, o).await
    }
    async fn fetch_part(
        &self,
        r: &RemoteRef,
        part: &RemotePart,
        p: Priority,
        o: &mut (dyn AsyncWrite + Send + Unpin),
    ) -> Result<u64> {
        self.0.fetch_part(r, part, p, o).await
    }
    async fn apply(&self, op: RemoteOp<'_>, retry: bool) -> Result<OpOutcome> {
        self.0.apply(op, retry).await
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_that_lies_is_not_believed() {
    for style in BOTH {
        let mut b = Bench::new(FakeServer::new(style)).await;
        send_away(&mut b, "Work").await;
        for i in 0..150 {
            b.server.deliver_at("Work", letter(i), LONG_AGO + i * 60);
        }
        let row = b.session.store.account(b.id).await.unwrap();
        let submitter = Arc::new(b.server.clone());
        let link = Link {
            provider: Arc::new(Liar(b.server.clone())),
            submitter,
            filters: None,
        };
        let liar = Account::new(&b.session, &row, link).await.unwrap();
        let what = What::query(QUERY);
        let (number, stop) = (1, CancellationToken::new());
        b.session.search.servers.lock().latest(&what, b.id).job = Some(Job {
            number,
            stop,
            waits: false,
        });
        let asking = Asking {
            s: b.session.clone(),
            account: b.id,
            what,
            limit: 100,
            seen: 0,
            number,
        };
        asking.ask(&liar).await.unwrap();
        // The 40 repetitions and the 20 real ones are within the first hundred, the rest are ghosts.
        let found = found(&b, QUERY).await;
        assert_eq!(found.len(), 20, "{style:?}: {found:?}");
        let b_ = b
            .session
            .search
            .servers
            .lock()
            .answer(&What::query(QUERY), b.id)
            .map(|a| (a.more, a.hits.len()));
        assert_eq!(b_, Some((true, 20)));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_is_told_after_the_end() {
    let mut b = Bench::new(with_letters(Style::Folders, "INBOX", 3)).await;
    answered(&mut b, QUERY).await;
    while let Ok(Some(e)) = tokio::time::timeout(Duration::from_millis(100), b.events.next()).await
    {
        assert!(!matches!(e, AppEvent::CoverageChanged { .. }), "{e:?}");
    }
}
