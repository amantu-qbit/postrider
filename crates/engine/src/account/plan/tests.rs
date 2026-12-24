mod operations;

use super::polling::{POLL_ATTENDED, POLL_INBOX, POLL_REST};
use super::*;
use pr_types::Error;

fn scope(id: &str, rank: u8) -> SyncScope {
    SyncScope {
        id: id.into(),
        mailboxes: vec![id.into()],
        rank,
        poll: None,
    }
}
fn caps(push: bool, drop_box: bool) -> ProviderCaps {
    ProviderCaps {
        push,
        drop_box,
        ..ProviderCaps::default()
    }
}

/// Three folders that have been read completely, with nothing to do.
fn quiet(now: Instant) -> Plan {
    let mut p = Plan::new(now, 1);
    p.set_caps(now, &caps(true, false));
    p.set_scopes(
        now,
        vec![
            (scope("Work", 2), true, true),
            (scope("INBOX", 0), true, true),
            (scope("Sent", 1), true, true),
        ],
    );
    p.add(now, &wanted(|w| w.listening = Some(true)));
    p.operations_wait_for(now, &[]);
    p.listed(now);
    let all = p.to_ask(now);
    p.asked(now, &all, &[]);
    p.have_texts();
    assert_eq!(p.next(now), None);
    p
}
fn wanted(f: impl FnOnce(&mut Wanted)) -> Wanted {
    let mut w = Wanted::default();
    f(&mut w);
    w
}
/// Nothing can be sent, and there are no texts to get.
fn nothing_else(p: &mut Plan) {
    p.operations_wait_for(Instant::now(), &[]);
    p.have_texts();
}
fn seconds(n: u64) -> Duration {
    Duration::from_secs(n)
}

/// What the plan wants until nothing is left. The scopes have so many older messages, of which the server sends
/// 200 at a time.
fn carry_out(p: &mut Plan, now: Instant, mut older: Vec<u32>) -> Vec<Piece> {
    let mut order = Vec::new();
    while let Some(piece) = p.next(now) {
        match piece {
            // Whatever has been read may be what a change was waiting for. Looking costs nothing.
            Piece::Operation => {
                p.operations_wait_for(now, &[]);
                continue;
            }
            Piece::Ask => {
                let asked = p.to_ask(now);
                p.asked(now, &asked, &[]);
                continue;
            }
            Piece::Sync(i) => p.synced(now, i, false),
            Piece::Newest => {
                let mailbox = p.behind().unwrap().to_owned();
                p.is_ahead(mailbox);
            }
            Piece::Texts => p.have_texts(),
            Piece::Backfill(i) => {
                let n = older[i].min(200);
                older[i] -= n;
                p.backfilled(i, n, older[i] == 0);
            }
            _ => panic!("{piece:?}"),
        }
        order.push(piece);
    }
    order
}

/// An account whose mailboxes are known, and nothing else.
fn just_added(now: Instant, scopes: Vec<SyncScope>) -> Plan {
    let mut p = Plan::new(now, 1);
    p.operations_wait_for(now, &[]);
    assert_eq!(p.next(now), Some(Piece::Mailboxes));
    p.listed(now);
    p.set_scopes(now, scopes.into_iter().map(|s| (s, false, false)).collect());
    p
}

#[tokio::test]
async fn a_new_account_shows_its_inbox_first() {
    use Piece::*;
    let now = Instant::now();
    let mut p = just_added(now, vec![scope("Work", 2), scope("INBOX", 0)]);
    let order = carry_out(&mut p, now, vec![150, 0]);
    assert_eq!(
        order,
        [Sync(0), Backfill(0), Sync(1), Texts, Backfill(1), Texts]
    );
}

#[tokio::test]
async fn a_few_pages_of_a_large_inbox_come_before_the_other_mailboxes_and_the_rest_after_them() {
    use Piece::*;
    let now = Instant::now();
    let mut p = just_added(now, vec![scope("Work", 2), scope("INBOX", 0)]);
    let order = carry_out(&mut p, now, vec![1000, 0]);
    let begin = [
        Sync(0),
        Backfill(0),
        Backfill(0),
        Backfill(0),
        Sync(1),
        Texts,
    ];
    assert_eq!(order[..6], begin);
    assert_eq!(
        order[6..],
        [Backfill(0), Texts, Backfill(0), Texts, Backfill(1), Texts]
    );
}

/// The first pages may have been here before, or the server sends little at a time.
#[tokio::test]
async fn the_inbox_does_not_keep_the_others_waiting_for_long() {
    let now = Instant::now();
    let mut p = just_added(now, vec![scope("Work", 2), scope("INBOX", 0)]);
    p.synced(now, 0, false);
    nothing_else(&mut p);
    let mut portions = 0;
    while p.next(now) == Some(Piece::Backfill(0)) {
        p.backfilled(0, 0, false);
        nothing_else(&mut p);
        portions += 1;
    }
    assert_eq!((portions, p.next(now)), (10, Some(Piece::Sync(1))));

    // Nor if its older mail cannot be had.
    let mut p = just_added(now, vec![scope("Work", 2), scope("INBOX", 0)]);
    p.synced(now, 0, false);
    nothing_else(&mut p);
    assert_eq!(p.next(now), Some(Piece::Backfill(0)));
    p.failed(now, Piece::Backfill(0), Error::network("x"));
    assert_eq!(p.next(now), Some(Piece::Sync(1)));
}

/// On a train a connection lives for some seconds, and each brings some of the older mail. Another server ends it
/// whenever somebody asks for the same message.
#[tokio::test]
async fn who_gets_further_each_time_does_not_wait_longer_and_longer() {
    let piece = Piece::Backfill(0);
    for further in [true, false] {
        let now = Instant::now();
        let mut p = just_added(now, vec![scope("INBOX", 0)]);
        p.synced(now, 0, false);
        nothing_else(&mut p);
        let mut at = now;
        for _ in 0..8 {
            if further {
                p.got_further(piece);
            } else {
                p.lost(at, Duration::ZERO);
            }
            p.failed(at, piece, Error::network("lost"));
            at = p
                .agenda(at)
                .into_iter()
                .find(|(one, _)| *one == piece)
                .unwrap()
                .1;
        }
        let took = at - now;
        assert_eq!(took <= seconds(10), further, "{took:?}");
        assert!(further || took >= seconds(3600), "{took:?}");
    }
}

#[tokio::test]
async fn older_mail_of_the_mailbox_on_the_screen_comes_first() {
    let now = Instant::now();
    let mut p = just_added(
        now,
        vec![scope("Work", 2), scope("INBOX", 0), scope("Lists", 2)],
    );
    p.synced(now, 0, false);
    p.add(now, &wanted(|w| w.visit = Some("Lists".into())));
    nothing_else(&mut p);
    assert_eq!(p.next(now), Some(Piece::Sync(2)));
    p.synced(now, 2, false);
    let mut order = Vec::new();
    for _ in 0..12 {
        nothing_else(&mut p);
        let piece = p.next(now).unwrap();
        match piece {
            Piece::Sync(i) => p.synced(now, i, false),
            Piece::Backfill(i) => p.backfilled(i, 250, false),
            _ => panic!("{piece:?}"),
        }
        order.push(piece);
    }
    use Piece::*;
    let first_pages = [Backfill(2), Backfill(2), Backfill(0), Backfill(0), Sync(1)];
    assert_eq!(order[..5], first_pages);
    assert_eq!(order[5..], [Backfill(2); 7], "they are still looking at it");
}

/// Google and JMAP: one scope for everything, read in the order in which messages were received.
#[tokio::test]
async fn where_mailboxes_share_a_scope_the_screen_is_filled_ahead() {
    use Piece::*;
    let now = Instant::now();
    let everything = |rank| SyncScope {
        mailboxes: ["Archive", "INBOX", "Work"].map(String::from).to_vec(),
        ..scope("everything", rank)
    };
    let mut p = just_added(now, vec![everything(0), scope("Spam", 3)]);
    p.begin_with("INBOX");
    p.begin_with("Archive");
    assert_eq!(p.behind(), None, "the newest messages of all come first");
    p.synced(now, 0, false);
    nothing_else(&mut p);
    assert_eq!((p.next(now), p.behind()), (Some(Newest), Some("INBOX")));
    p.is_ahead("INBOX".into());
    assert_eq!(p.next(now), Some(Backfill(0)));

    // The user opens another one, and comes back.
    p.add(now, &wanted(|w| w.visit = Some("Work".into())));
    assert_eq!(p.next(now), Some(Ask));
    p.asked(now, &[0], &[]);
    assert_eq!((p.next(now), p.behind()), (Some(Newest), Some("Work")));
    p.is_ahead("Work".into());
    p.add(now, &wanted(|w| w.visit = Some("INBOX".into())));
    p.asked(now, &[0], &[]);
    assert_eq!(p.next(now), Some(Backfill(0)), "once is enough");

    // With nothing left to fetch, everything is there.
    p.backfilled(0, 10, true);
    p.add(now, &wanted(|w| w.visit = Some("Archive".into())));
    assert_eq!(p.behind(), None);
    // A mailbox with a scope of its own is not behind anything.
    p.add(now, &wanted(|w| w.visit = Some("Spam".into())));
    p.synced(now, 1, false);
    assert_eq!(p.behind(), None);
}

#[tokio::test]
async fn what_the_user_did_goes_before_everything_else() {
    let now = Instant::now();
    let mut p = quiet(now);
    p.add(
        now,
        &wanted(|w| (w.ask_all, w.operations, w.mailboxes) = (true, true, true)),
    );
    assert_eq!(p.next(now), Some(Piece::Operation));
    p.operations_wait_for(now, &["Work".into()]);
    assert_eq!(p.next(now), Some(Piece::Ask));
    let asked = p.to_ask(now);
    p.asked(now, &asked, &["INBOX".into()]);
    assert_eq!(
        p.next(now),
        Some(Piece::Sync(2)),
        "their changes wait for this one"
    );
    p.synced(now, 2, false);
    assert_eq!(p.next(now), Some(Piece::Operation), "and can go out now");
}

#[tokio::test]
async fn a_change_is_sent_as_soon_as_any_mailbox_may_have_brought_its_address() {
    let now = Instant::now();
    let mut p = quiet(now);
    // Somebody has moved the message. Nobody knows where to.
    p.operations_wait_for(now, &[]);
    p.changed("Work");
    assert_eq!(p.next(now), Some(Piece::Sync(2)));
    p.synced(now, 2, false);
    assert_eq!(p.next(now), Some(Piece::Operation));
}

#[tokio::test]
async fn only_what_has_changed_is_synced() {
    let now = Instant::now();
    let mut p = quiet(now);
    p.ask_all();
    p.operations_wait_for(now, &[]);
    assert_eq!(p.to_ask(now).len(), 3);
    p.asked(now, &[0, 1, 2], &["Sent".into()]);
    assert_eq!(p.next(now), Some(Piece::Sync(1)));
    p.synced(now, 1, true);
    nothing_else(&mut p);
    assert_eq!(p.next(now), Some(Piece::Sync(1)), "it was not finished");
    p.synced(now, 1, false);
    nothing_else(&mut p);
    assert_eq!(p.next(now), None);
}

#[tokio::test]
async fn whoever_asks_for_news_gets_more_than_what_the_server_says() {
    let now = Instant::now();
    let mut p = quiet(now);
    let due = |p: &Plan| {
        p.scopes
            .iter()
            .filter(|s| s.due)
            .map(|s| s.scope.id.clone())
            .collect::<Vec<_>>()
    };
    p.add(now, &wanted(|w| w.visit = Some("Work".into())));
    assert_eq!(due(&p), [""; 0], "a question is enough");
    let all = p.to_ask(now);
    p.asked(now, &all, &[]);

    p.add(now, &wanted(|w| (w.ask_all, w.look) = (true, true)));
    assert_eq!(due(&p), ["INBOX", "Work"]);
    let asked: Vec<_> = p
        .to_ask(now)
        .into_iter()
        .map(|i| p.scopes[i].scope.id.as_str())
        .collect();
    assert_eq!(asked, ["Sent"]);
}

#[tokio::test]
async fn the_mailbox_on_the_screen_comes_first() {
    let now = Instant::now();
    let mut p = quiet(now);
    p.add(now, &wanted(|w| w.visit = Some("Work".into())));
    assert_eq!((p.next(now), p.to_ask(now)), (Some(Piece::Ask), vec![2]));
    p.asked(now, &[2], &["Work".into()]);
    p.changed("INBOX");
    assert_eq!(p.next(now), Some(Piece::Sync(2)));
}

#[tokio::test]
async fn one_mailbox_in_trouble_does_not_stop_the_others() {
    let now = Instant::now();
    let mut p = quiet(now);
    p.changed("INBOX");
    p.changed("Work");
    p.failed(now, Piece::Sync(0), Error::protocol("nonsense"));
    assert_eq!(p.next(now), Some(Piece::Sync(2)));
    p.synced(now, 2, false);
    nothing_else(&mut p);
    assert_eq!(p.next(now), None);
    assert!(p.inbox_error().is_some());
    let again = p.next_at(now).unwrap();
    assert!(again > now + seconds(40) && again < now + seconds(80));
    assert_eq!(p.next(again), Some(Piece::Sync(0)));
    p.synced(again, 0, false);
    assert!(p.inbox_error().is_none());
}

#[tokio::test]
async fn a_lost_connection_is_a_coincidence_once() {
    let now = Instant::now();
    let mut p = quiet(now);
    p.changed("INBOX");
    assert_eq!(p.failed(now, Piece::Sync(0), Error::network("cut")), 1);
    assert!(p.inbox_error().is_none());
    let soon = p.next_at(now).unwrap();
    assert!(soon < now + seconds(2));
    assert_eq!(p.failed(soon, Piece::Sync(0), Error::network("cut")), 2);
    assert!(p.inbox_error().is_some());
    // The inbox is tried every few minutes for ever, everything else less and less often.
    let rest = |p: &mut Plan, piece| {
        for _ in 0..20 {
            p.failed(now, piece, Error::network("cut"));
        }
        p.trouble(piece).unwrap().after(now) - now
    };
    assert!(rest(&mut p, Piece::Sync(0)) <= seconds(375));
    assert!(rest(&mut p, Piece::Sync(1)) >= seconds(2700));
    assert!(rest(&mut p, Piece::Backfill(0)) >= seconds(2700));
}

#[tokio::test]
async fn new_mail_comes_although_older_mail_does_not() {
    let now = Instant::now();
    let mut p = quiet(now);
    p.scopes[0].complete = false;
    assert_eq!(p.next(now), Some(Piece::Backfill(0)));
    p.failed(now, Piece::Backfill(0), Error::protocol("nonsense"));
    assert_eq!(p.next(now), None);
    assert!(p.inbox_error().is_none(), "it is up to date");
    p.changed("INBOX");
    assert_eq!(p.next(now), Some(Piece::Sync(0)));
}

#[tokio::test]
async fn if_the_server_cannot_be_asked_every_mailbox_is_looked_at() {
    let now = Instant::now();
    let mut p = quiet(now);
    p.ask_all();
    p.operations_wait_for(now, &[]);
    p.failed(now, Piece::Ask, Error::network("cut"));
    assert_eq!(p.next(now), None, "it was probably a coincidence");
    let soon = p.next_at(now).unwrap();
    assert!(soon < now + seconds(2));
    assert_eq!(p.next(soon), Some(Piece::Ask));
    p.failed(soon, Piece::Ask, Error::network("cut"));
    for i in 0..3 {
        assert_eq!(p.next(soon), Some(Piece::Sync(i)));
        p.synced(soon, i, false);
        nothing_else(&mut p);
    }
    assert_eq!(p.next(soon), None);
    // The next time somebody wants to know, too, but at some time it is tried again.
    p.add(soon, &wanted(|w| w.ask = ["Sent".into()].into()));
    assert_eq!(p.next(soon), Some(Piece::Sync(1)));
    p.synced(soon, 1, false);
    p.ask_all();
    p.operations_wait_for(now, &[]);
    assert_eq!(p.next(soon + seconds(80)), Some(Piece::Ask));
}

#[tokio::test]
async fn many_mailboxes_in_trouble_do_not_keep_the_account_busy() {
    let start = Instant::now();
    let mut p = Plan::new(start, 1);
    let bad = |i: usize| i.is_multiple_of(2);
    p.set_scopes(
        start,
        (0..200)
            .map(|i| (scope(&format!("{i:03}"), 2), false, true))
            .collect(),
    );
    let (mut now, mut losses) = (start, Vec::new());
    while now < start + seconds(3600) {
        match p.next(now) {
            Some(Piece::Sync(i)) if bad(i) => {
                losses.push(now);
                // It takes the server twenty seconds to say nothing.
                now += seconds(20);
                p.lost(now, seconds(20));
                p.failed(now, Piece::Sync(i), Error::timeout("nothing"));
            }
            Some(Piece::Sync(i)) => p.synced(now, i, false),
            Some(Piece::Operation) => p.operations_wait_for(now, &[]),
            Some(Piece::Mailboxes) => p.listed(now),
            Some(Piece::Texts) => p.have_texts(),
            Some(Piece::Ask) => p.asked(now, &p.to_ask(now), &[]),
            Some(p) => panic!("{p:?}"),
            None => now = p.next_at(now).unwrap(),
        }
    }
    assert!(
        p.scopes.iter().enumerate().all(|(i, s)| bad(i) || s.begun),
        "the others have been read"
    );
    let (first, again) = losses.split_at(100);
    assert!(
        first.iter().all(|at| *at < start + seconds(100 * 20)),
        "each has had its chance"
    );
    assert!(again.len() <= 10, "and then {} attempts", again.len());
}

#[tokio::test]
async fn texts_that_end_the_connection_do_not_do_so_all_the_time() {
    let start = Instant::now();
    let mut p = quiet(start);
    p.texts = true;
    let (mut now, mut losses) = (start, 0);
    while now < start + seconds(3600) {
        match p.next(now) {
            Some(Piece::Texts) => {
                // Every other one of them.
                losses += 1;
                p.lost(now, seconds(0));
                p.failed(now, Piece::Texts, Error::network("cut"));
                p.texts_came();
            }
            Some(Piece::Mailboxes) => p.listed(now),
            Some(Piece::Ask) => p.asked(now, &p.to_ask(now), &[]),
            Some(p) => panic!("{p:?}"),
            None => now = p.next_at(now).unwrap(),
        }
    }
    assert!((20..=70).contains(&losses), "{losses}");
}

#[tokio::test]
async fn a_click_is_no_reason_to_try_another_change_again() {
    let now = Instant::now();
    let mut p = quiet(now);
    p.operations_failed(now, vec![7], &Error::protocol("not now"), false);
    p.operations_wait_for(now, &[]);
    let soon = p.next_at(now).unwrap();
    p.operations_failed(soon, vec![7], &Error::protocol("not now"), false);
    p.operations_wait_for(soon, &[]);
    assert!(p.next_at(soon).unwrap() >= soon + seconds(15));
    p.add(soon, &wanted(|w| w.operations = true));
    assert_eq!(
        (p.next(soon), p.left_out(soon)),
        (Some(Piece::Operation), vec![vec![7]]),
        "but not that one"
    );
    p.operations_wait_for(soon, &[]);
    p.add(soon, &wanted(|w| w.wake = true));
    assert_eq!(
        p.next(soon),
        Some(Piece::Operation),
        "somebody who wants it now gets it now"
    );
    assert_eq!(p.left_out(soon), [vec![7], vec![]]);
}

#[tokio::test]
async fn starting_over_is_tried_once() {
    let now = Instant::now();
    let mut p = quiet(now);
    assert!(p.restart(1));
    assert_eq!(p.next(now), Some(Piece::Sync(1)));
    assert!(!p.restart(1), "twice in a row is a mistake of the server");
    p.synced(now, 1, false);
    assert!(p.restart(1));
}

#[tokio::test]
async fn without_announcements_the_server_is_asked_more_often() {
    let now = Instant::now();
    let mut p = quiet(now);
    assert!(p.next_at(now).unwrap() >= now + LIST_EVERY);
    p.add(now, &wanted(|w| w.listening = Some(false)));
    assert_eq!(p.next(now), None, "it has just been asked");
    assert_eq!(p.next_at(now), Some(now + POLL_INBOX));
    assert_eq!(p.next(now + POLL_INBOX), Some(Piece::Ask));
    assert_eq!(
        p.to_ask(now + POLL_INBOX),
        [0],
        "the others are not due yet"
    );
    assert_eq!(
        p.to_ask(now + POLL_REST),
        [0, 1, 2],
        "all in one round trip"
    );
}

#[tokio::test]
async fn a_connection_is_kept_if_the_next_question_comes_soon() {
    let now = Instant::now();
    let needs_it = |p: Plan| p.needs_connection_soon(now);
    assert!(
        needs_it(silent(now, &caps(false, false))),
        "to sign in every two minutes is a burden for a server"
    );
    assert!(
        !needs_it(quiet(now)),
        "this one says when there is something new"
    );
    assert!(
        !needs_it(silent(now, &caps(false, true))),
        "nobody else gets into a drop box as long as we are there"
    );
}

/// It has been asked at `now` for the last time.
fn silent(now: Instant, caps: &ProviderCaps) -> Plan {
    let mut p = quiet(now);
    p.set_caps(now, caps);
    p.discarded(now);
    p.add(now, &wanted(|w| w.listening = Some(false)));
    p
}

#[tokio::test]
async fn while_somebody_is_there_the_inbox_is_asked_for_more_often() {
    let now = Instant::now();
    let mut p = silent(now, &caps(false, false));
    p.attend(true);
    assert_eq!(p.next(now), None, "it has just been asked");
    let mut at = now;
    for n in 1..=5 {
        assert_eq!(p.next_at(at), Some(now + n * POLL_ATTENDED));
        at = now + n * POLL_ATTENDED;
        assert_eq!(
            (p.next(at), p.to_ask(at)),
            (Some(Piece::Ask), vec![0]),
            "not the others"
        );
        p.asked(at, &[0], &[]);
    }
    p.attend(false);
    p.asked(at, &[0], &[]);
    assert_eq!(p.next_at(at), Some(at + POLL_INBOX));
}

#[tokio::test]
async fn the_mailbox_on_the_screen_is_asked_as_often_as_the_inbox() {
    let now = Instant::now();
    let visit =
        |p: &mut Plan, now, mailbox: &str| p.add(now, &wanted(|w| w.visit = Some(mailbox.into())));
    let ask = |p: &mut Plan, now, scopes: &[usize]| {
        assert_eq!(
            (p.next(now), p.to_ask(now)),
            (Some(Piece::Ask), scopes.to_vec())
        );
        p.asked(now, scopes, &[]);
    };
    let mut p = silent(now, &caps(false, false));
    p.attend(true);
    visit(&mut p, now, "Work");
    ask(&mut p, now, &[0, 2]);
    let (second, third) = (now + POLL_ATTENDED, now + 2 * POLL_ATTENDED);
    assert_eq!(p.next_at(now), Some(second));
    ask(&mut p, second, &[0, 2]);
    ask(&mut p, third, &[0, 2]);
    // From one to the next. The first one would have been due in a moment.
    visit(&mut p, third, "Sent");
    ask(&mut p, third, &[0, 1, 2]);
    ask(&mut p, third + POLL_ATTENDED, &[0, 1]);
    p.attend(false);
    let last = third + 2 * POLL_ATTENDED;
    ask(&mut p, last, &[0, 1]);
    assert_eq!(p.next_at(last), Some(last + POLL_INBOX));
    ask(&mut p, last + POLL_INBOX, &[0, 1]);

    let minutes = |mut p: Plan| {
        p.attend(true);
        visit(&mut p, now, "Work");
        p.asked(now, &[0, 2], &[]);
        (p.scopes[2].poll_at - now).as_secs() / 60
    };
    assert_eq!(minutes(quiet(now)), 60, "the server tells us");
    let mut busy = silent(now, &caps(false, false));
    busy.ask_less();
    assert_eq!(minutes(busy), 2);
    let mut slow = silent(now, &caps(false, false));
    slow.scopes[0].scope.poll = Some(seconds(3 * 60));
    assert_eq!(
        minutes(slow),
        3,
        "the provider does not want even the inbox to be asked more often"
    );
}

#[tokio::test]
async fn whoever_comes_back_sees_what_is_new_at_once() {
    let now = Instant::now();
    let mut p = silent(now, &caps(false, false));
    let later = now + seconds(60);
    assert_eq!(p.next(later), None);
    p.attend(true);
    assert_eq!(p.next(later), Some(Piece::Ask));
    p.synced(later, 0, false);
    nothing_else(&mut p);
    // Every key says that they are still there.
    p.attend(true);
    assert_eq!(p.next(later), None);
    assert_eq!(p.next_at(later), Some(later + POLL_ATTENDED));
}

#[tokio::test]
async fn a_server_that_minds_is_not_asked_more_often() {
    let now = Instant::now();
    let polls = |mut p: Plan| {
        let first = p.next_at(now).unwrap();
        p.asked(now, &[0], &[]);
        assert_eq!(p.next_at(now), Some(first));
        first - now
    };
    let mut drop_box = silent(now, &caps(false, true));
    drop_box.attend(true);
    assert_eq!(polls(drop_box), POLL_INBOX, "each time costs a sign-in");

    let mut busy = silent(now, &caps(false, false));
    busy.ask_less();
    busy.attend(true);
    assert_eq!(polls(busy), POLL_INBOX);
    // A request outside of the worker has met it.
    let mut busy = silent(now, &caps(false, false));
    busy.add(now, &wanted(|w| w.limited = true));
    busy.attend(true);
    assert_eq!(polls(busy), POLL_INBOX);

    let mut announced = quiet(now);
    announced.attend(true);
    assert_eq!(polls(announced), LIST_EVERY, "it tells us");
}

#[tokio::test]
async fn what_a_provider_wants_holds_as_long_as_the_server_does_its_part() {
    // The inbox is announced, so it is enough to ask for it every half an hour, and for the others every
    // five minutes, because nobody announces them.
    let scopes = || {
        let with = |s: SyncScope, minutes: u64| SyncScope {
            poll: Some(seconds(minutes * 60)),
            ..s
        };
        vec![
            (with(scope("INBOX", 0), 30), true, true),
            (with(scope("Work", 2), 5), true, true),
        ]
    };
    let now = Instant::now();
    let polls = |push, listening| {
        let mut p = Plan::new(now, 1);
        p.set_caps(now, &caps(push, false));
        p.set_scopes(now, scopes());
        p.add(now, &wanted(|w| w.listening = Some(listening)));
        p.asked(now, &[0, 1], &[]);
        p.scopes
            .iter()
            .map(|s| (s.poll_at - now).as_secs() / 60)
            .collect::<Vec<_>>()
    };
    assert_eq!(polls(true, true), [30, 5]);
    assert_eq!(
        polls(true, false),
        [2, 5],
        "a firewall holds the announcements back"
    );
    assert_eq!(
        polls(false, false),
        [30, 5],
        "it was never expected to announce anything"
    );

    // It may be asked more often while somebody waits, but only if nobody announces anything.
    let attended = |poll: u64, listening| {
        let mut p = Plan::new(now, 1);
        p.set_caps(now, &caps(true, false));
        p.set_scopes(
            now,
            vec![(
                SyncScope {
                    poll: Some(seconds(poll)),
                    ..scope("INBOX", 0)
                },
                true,
                true,
            )],
        );
        p.add(now, &wanted(|w| w.listening = Some(listening)));
        p.attend(true);
        p.asked(now, &[0], &[]);
        (p.scopes[0].poll_at - now).as_secs()
    };
    assert_eq!(
        [
            attended(60, false),
            attended(600, false),
            attended(15, false)
        ],
        [20, 20, 15]
    );
    assert_eq!([attended(60, true), attended(600, true)], [60, 600]);
}

#[tokio::test]
async fn shorter_intervals_count_from_the_last_time_it_was_asked() {
    let with = |minutes: u64| {
        let s = SyncScope {
            poll: Some(seconds(minutes * 60)),
            ..scope("Work", 2)
        };
        vec![(scope("INBOX", 0), true, true), (s, true, true)]
    };
    let now = Instant::now();
    let mut p = Plan::new(now, 1);
    p.set_scopes(now, with(15));
    p.asked(now, &[0, 1], &[]);
    let at = |p: &Plan| p.scopes[1].poll_at - now;
    assert_eq!(at(&p), seconds(900));
    // The server does not let us listen, and the provider wants to ask every five minutes instead.
    p.set_scopes(now + seconds(100), with(5));
    assert_eq!(at(&p), seconds(300));
    p.set_scopes(now + seconds(200), with(15));
    assert_eq!(at(&p), seconds(300), "what was planned stays");
}

/// For every state in which there is nothing to do: there has to be something to do at the time given, or
/// the worker would spin, and nothing before that, or it would come too late.
#[tokio::test]
async fn it_wakes_up_when_there_is_something_to_do_and_not_before() {
    let start = Instant::now();
    for seed in 0..600u64 {
        let mut now = start;
        let mut p = quiet(now);
        p.discard_at = (seed % 3 == 0).then_some(now);
        let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut random = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        for _ in 0..60 {
            let x = random();
            let i = (x >> 8) as usize % 3;
            let error = || match (x >> 16) % 4 {
                0 => Error::protocol("x"),
                1 => Error::rate_limited("x").with_retry_after(seconds((x >> 20) % 1000)),
                2 => Error::auth("x"),
                _ => Error::network("x"),
            };
            let piece = || match (x >> 32) % 7 {
                0 => Piece::Operation,
                1 => Piece::Ask,
                2 => Piece::Sync(i),
                3 => Piece::Mailboxes,
                4 => Piece::Texts,
                5 => Piece::Discard,
                _ => Piece::Backfill(i),
            };
            let operations = || vec![(x >> 24) as i64 % 5, (x >> 28) as i64 % 5];
            match x % 19 {
                0..=2 => {
                    p.failed(now, piece(), error());
                }
                3 => p.lost(now, seconds((x >> 40) % 60)),
                4 => p.changed("Sent"),
                5 => p.synced(now, i, x & 64 != 0),
                6 => {
                    p.restart(i);
                }
                7 => p.operations_wait_for(now, &["Work".into()]),
                8 => p.add(now, &wanted(|w| w.operations = true)),
                9 => p.backfilled(i, (x >> 24) as u32 % 300, x & 64 != 0),
                10 => p.add(now, &wanted(|w| w.wake = x & 64 != 0)),
                11 => p.add(now, &wanted(|w| w.listening = Some(x & 64 != 0))),
                12 => p.attend(x & 64 != 0),
                13 | 14 => drop(p.operations_failed(now, operations(), &error(), x & 64 != 0)),
                15 => p.operations_over(&operations()),
                16 => p.may_send_at(now + seconds((x >> 40) % 300)),
                17 => p.add(
                    now,
                    &wanted(|w| w.visit = Some(["INBOX", "Sent", "Work"][i].into())),
                ),
                _ => p.ask_all(),
            }
            match p.next(now) {
                None => {
                    let at = p.next_at(now).unwrap();
                    assert!(at > now, "seed {seed}: {p:?}");
                    for part in 1..8 {
                        assert_eq!(
                            p.next(now + (at - now) * part / 8),
                            None,
                            "seed {seed}: {p:?}"
                        );
                    }
                    now = at;
                    assert!(p.next(now).is_some(), "seed {seed}: {p:?}");
                }
                Some(Piece::Texts) => p.have_texts(),
                Some(Piece::Mailboxes) => p.listed(now),
                Some(Piece::Discard) => p.discarded(now),
                Some(Piece::Operation) => {
                    p.operations_wait_for(now, &[]);
                    assert_ne!(p.next(now), Some(Piece::Operation), "seed {seed}: {p:?}");
                }
                Some(Piece::Ask) => {
                    let asked = p.to_ask(now);
                    assert!(!asked.is_empty(), "seed {seed}: {p:?}");
                    p.asked(now, &asked, &[]);
                }
                Some(_) => {}
            }
        }
    }
}

#[tokio::test]
async fn a_drop_box_is_tidied_up_after_connecting_and_then_once_an_hour() {
    let now = Instant::now();
    let mut p = quiet(now);
    assert_eq!(p.next(now), None);
    // That it is one may only turn out when it answers.
    p.set_caps(now, &caps(false, true));
    assert_eq!(p.next(now), Some(Piece::Discard));
    p.discarded(now);
    p.set_caps(now, &caps(false, true));
    assert_eq!(p.next(now), None, "not after each connecting");
    assert!(
        p.agenda(now)
            .iter()
            .any(|(piece, at)| *piece == Piece::Discard && *at == now + DISCARD_EVERY)
    );
}
