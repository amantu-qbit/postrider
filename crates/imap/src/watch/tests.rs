use super::*;
use crate::{
    facts::Layout,
    mailboxes::Entry,
    testing::{Scripted, connector, password},
};
use pr_types::ErrorKind;

const QUICK: Times = Times {
    renew: Duration::from_millis(200),
    soon: Duration::from_millis(100),
    patience: Duration::from_millis(400),
    tick: Duration::from_millis(50),
};

const OPEN: &str = "C: %a EXAMINE \"INBOX\"
    S: * 3 EXISTS
    S: * OK [UIDVALIDITY 1] valid
    S: %a OK [READ-ONLY] open
    C: %n NOOP
    C: %l LIST \"\" \"*\"
    C: %s STATUS \"Work\" (MESSAGES UNSEEN UIDNEXT UIDVALIDITY)
    S: %n OK
    S: * LIST () \"/\" INBOX
    S: * LIST () \"/\" Work
    S: %l OK
    S: * STATUS Work (MESSAGES 6 UNSEEN 0 UIDNEXT 9)
    S: %s OK\n";

/// The same again. What comes in the meantime is `news`.
fn asked_again(news: &str) -> String {
    let start = OPEN.find("C: %n").unwrap_or_default();
    OPEN[start..].replace("S: %n", &format!("{news}\nS: %n"))
}

fn entry(id: &str, attributes: &[&str]) -> Entry {
    Entry {
        id: id.into(),
        delimiter: Some('/'),
        attributes: attributes.iter().map(|a| (*a).to_owned()).collect(),
    }
}

fn facts() -> Facts {
    let facts = Facts::default();
    let entries = vec![
        entry("INBOX", &["subscribed"]),
        entry("Work", &["subscribed"]),
        entry("Hidden", &[]),
    ];
    facts.set_layout(Layout {
        entries,
        ..Layout::default()
    });
    facts
}

fn scope(id: &str, rank: u8) -> SyncScope {
    SyncScope {
        id: id.into(),
        mailboxes: vec![id.into()],
        rank,
        poll: None,
    }
}

fn scopes() -> Vec<SyncScope> {
    vec![scope("Work", 2), scope("INBOX", 0)]
}

/// What is heard until the server leaves, and how it ended.
async fn hear(caps: &str, script: &str, times: Times) -> (Vec<String>, Error) {
    hear_about(&facts(), &scopes(), caps, script, times).await
}

async fn hear_about(
    facts: &Facts,
    scopes: &[SyncScope],
    caps: &str,
    script: &str,
    times: Times,
) -> (Vec<String>, Error) {
    let script = format!("S: * PREAUTH [CAPABILITY IMAP4rev1 {caps}] ready\n{script}");
    let server = Scripted::new(&[&script]);
    let pool = Pool::new(connector(server.port, password("secret")));
    let (tx, mut rx) = mpsc::channel(100);
    let ended = watch_with(&pool, facts, scopes, &tx, times).await;
    drop(tx);
    server.finish();
    let mut out = Vec::new();
    while let Some(signal) = rx.recv().await {
        out.push(match signal {
            RemoteSignal::Listening => "listening".to_owned(),
            RemoteSignal::MailboxesChanged => "mailboxes".to_owned(),
            RemoteSignal::Changed { scopes } => scopes.join("+"),
        });
    }
    (out, ended.unwrap_err())
}

#[tokio::test]
async fn every_kind_of_news() {
    let script = format!(
        "{OPEN}
         C: %b IDLE
         S: + idling
         wait 30
         S: * OK Still here
         S: * 3 EXISTS
         S: * 0 RECENT
         wait 30
         S: * 4 EXISTS
         S: * 1 RECENT
         S: * STATUS \"INBOX\" (MESSAGES 4)
         wait 150
         S: * 2 FETCH (FLAGS (\\Seen))
         wait 150
         S: * 2 EXPUNGE
         S: * VANISHED 5
         wait 150
         S: * STATUS Work (MESSAGES 7 UNSEEN 0)
         wait 150
         S: * STATUS Work (MESSAGES 7)
         S: * STATUS Hidden (MESSAGES 7)
         S: * LIST (\\Subscribed) \"/\" Work
         wait 150
         S: * LIST () \"/\" New
         wait 150
         S: * LIST (\\NonExistent) \"/\" Work
         wait 150"
    );
    let (heard, e) = hear("IDLE", &script, TIMES).await;
    assert_eq!(
        heard,
        [
            "listening",
            "INBOX",
            "INBOX",
            "INBOX",
            "Work",
            "mailboxes",
            "mailboxes"
        ]
    );
    assert_eq!(e.kind, ErrorKind::Network);
}

/// `IDLE` begins anew from time to time, and that is no news. A server that does not react any more
/// is given up.
#[tokio::test]
async fn silence() {
    let script = format!(
        "{OPEN}
         C: %b IDLE
         S: + idling
         C: DONE
         S: %b OK done
         {}
         C: %b IDLE
         S: * 3 EXISTS
         S: + idling
         C: DONE
         S: * 5 EXISTS
         S: %b OK done
         {}
         C: %b IDLE
         S: + idling
         C: DONE
         wait 700",
        asked_again("S: * 3 EXISTS"),
        asked_again(""),
    );
    let begun = Instant::now();
    let (heard, e) = hear("IDLE", &script, QUICK).await;
    assert_eq!(heard, ["listening", "INBOX"]);
    assert_eq!(
        (e.kind, e.message.as_str()),
        (ErrorKind::Network, "The server does not answer any more")
    );
    assert!(begun.elapsed() < Duration::from_secs(5));
}

/// Without `NOTIFY` we have to ask about the other mailboxes, and hear about the inbox as well
/// while we do.
#[tokio::test]
async fn asking_about_the_others() {
    let round = |news: &str, answer: &str| {
        let ask =
            asked_again(news).replace("S: * STATUS Work (MESSAGES 6 UNSEEN 0 UIDNEXT 9)", answer);
        format!("C: DONE\nS: %b OK done\n{ask}\nC: %b IDLE\nS: + idling\n")
    };
    let same = "S: * STATUS Work (MESSAGES 6 UNSEEN 0 UIDNEXT 9)";
    let rounds = [
        round("", same),
        round("", "S: * STATUS Work (MESSAGES 7 UNSEEN 1 UIDNEXT 10)"),
        round(
            "S: * 2 FETCH (FLAGS (\\Seen))",
            "S: * STATUS Work (MESSAGES 7 UNSEEN 1 UIDNEXT 10)",
        ),
        round(
            "S: * 4 EXISTS",
            "S: * STATUS Work (MESSAGES 7 UNSEEN 0 UIDNEXT 10)",
        ),
        // The server answers from memory, or it has nothing to say.
        round("", ""),
        round("", ""),
    ];
    let new = round("", "").replace("S: * LIST () \"/\" Work", "S: * LIST () \"/\" Play");
    let script = format!(
        "{OPEN}C: %b IDLE\nS: + idling\n{}{new}wait 150",
        rounds.concat()
    );
    let (heard, _) = hear("IDLE", &script, QUICK).await;
    assert_eq!(
        heard,
        [
            "listening",
            "Work",
            "INBOX",
            "INBOX+Work",
            "mailboxes",
            "mailboxes"
        ]
    );
}

/// Archiving a message changes the inbox, but `All Mail` not in a way that `IDLE` would tell.
#[tokio::test]
async fn on_google_the_inbox_is_open() {
    let ask = |n: u32, spam: &str| {
        let more = if spam.is_empty() {
            ""
        } else {
            "C: %l LIST \"\" \"*\"\n"
        };
        let (question, answer) = match spam {
            "" => ("", String::new()),
            s => (
                "C: %t STATUS \"[Gmail]/Spam\" (MESSAGES UNSEEN UIDNEXT UIDVALIDITY HIGHESTMODSEQ)\n",
                format!("{s}\nS: %t OK\n"),
            ),
        };
        let end = if spam.is_empty() { "" } else { "S: %l OK\n" };
        format!(
            "C: %n NOOP
             {more}C: %s STATUS \"[Gmail]/All Mail\" (MESSAGES UNSEEN UIDNEXT UIDVALIDITY HIGHESTMODSEQ)
             {question}S: %n OK
             {end}S: * STATUS \"[Gmail]/All Mail\" (MESSAGES 30 UIDNEXT 31 UIDVALIDITY 9 UNSEEN 0 HIGHESTMODSEQ {n})
             S: %s OK
             {answer}C: %b IDLE
             S: + idling\n"
        )
    };
    let spam = |n: u32| format!("S: * STATUS [Gmail]/Spam (MESSAGES {n})");
    let done = "C: DONE\nS: %b OK done\n";
    let script = format!(
        "S: * PREAUTH [CAPABILITY IMAP4rev1 IDLE X-GM-EXT-1 CONDSTORE] ready
         C: %a EXAMINE \"INBOX\"
         S: * 3 EXISTS
         S: %a OK [READ-ONLY] open
         {}S: * 3 EXPUNGE
         {done}{}{done}{}{done}{}wait 150",
        ask(5, &spam(4)),
        ask(5, ""),
        ask(6, &spam(4)),
        ask(6, ""),
    );
    let server = Scripted::new(&[&script]);
    let pool = Pool::new(connector(server.port, password("secret")));
    let facts = Facts::default();
    let special = google::Special {
        all: "[Gmail]/All Mail".into(),
        ..google::Special::default()
    };
    facts.set_layout(Layout {
        google: Some(special),
        ..Layout::default()
    });
    let scope = |id: &str, rank| SyncScope {
        id: id.into(),
        mailboxes: vec![id.into()],
        rank,
        poll: None,
    };
    let (tx, mut rx) = mpsc::channel(100);
    let times = Times {
        renew: Duration::from_millis(150),
        ..QUICK
    };
    let ended = watch_with(
        &pool,
        &facts,
        &[scope("[Gmail]/Spam", 3), scope(google::LABEL, 0)],
        &tx,
        times,
    )
    .await;
    server.finish();
    ended.unwrap_err();
    let all = || RemoteSignal::Changed {
        scopes: vec![google::LABEL.into()],
    };
    assert_eq!(rx.recv().await, Some(RemoteSignal::Listening));
    // The message that has left the inbox, and the one that has got a label.
    assert_eq!(
        (rx.recv().await, rx.recv().await),
        (Some(all()), Some(all()))
    );
    drop(tx);
    assert_eq!(rx.recv().await, None);
}

#[test]
fn what_is_asked_about() {
    let scopes = scopes();
    let plan = Plan::new(&scopes, &scopes[1], "INBOX".into(), false);
    assert_eq!(
        (plan.open.as_str(), plan.soon.len(), plan.others.as_slice()),
        ("INBOX", 0, &["Work".to_owned()][..])
    );
    // Yahoo reports new mail after minutes, and nothing else.
    assert_eq!(
        Plan::new(&scopes, &scopes[1], "INBOX".into(), true).soon,
        ["INBOX"]
    );
    let many: Vec<SyncScope> = (0..500)
        .map(|n| SyncScope {
            id: n.to_string(),
            rank: 2,
            ..scopes[0].clone()
        })
        .collect();
    let plan = Plan::new(&many, &many[7], "7".into(), false);
    assert_eq!((plan.others.len(), plan.places.len()), (MOST_ASKED, 500));
}

#[tokio::test]
async fn servers_that_do_not_idle() {
    let (heard, e) = hear("IDLE", &format!("{OPEN}C: %b IDLE\nS: %b BAD what?"), QUICK).await;
    assert!(heard.is_empty());
    assert_eq!(
        (e.kind, e.detail.as_deref()),
        (ErrorKind::Unsupported, Some("what?"))
    );
    // This one says yes and stops at once. That must not become a busy loop.
    let once = "C: %b IDLE\nS: + idling\nS: %b OK that was it\n";
    let (heard, e) = hear("IDLE", &format!("{OPEN}{once}{once}{once}"), QUICK).await;
    assert_eq!((heard.len(), e.kind), (1, ErrorKind::Unsupported));
    let (heard, e) = hear("", "", QUICK).await;
    assert_eq!((heard.len(), e.kind), (0, ErrorKind::Unsupported));
}

/// After the first event Dovecot tells everything once more.
#[tokio::test]
async fn all_mailboxes_at_once() {
    let script = format!(
        "C: %a EXAMINE \"INBOX\"
         C: %b {NOTIFY}
         S: * 3 EXISTS
         S: * OK [UIDVALIDITY 1] valid
         S: %a OK [READ-ONLY] open
         S: * STATUS Work (MESSAGES 7 UNSEEN 0 HIGHESTMODSEQ 5)
         S: * STATUS Hidden (MESSAGES 7 UNSEEN 0 HIGHESTMODSEQ 5)
         S: %b OK
         C: %c IDLE
         S: + idling
         wait 30
         S: * LIST () \"/\" Work
         S: * LIST (\\Subscribed) \"/\" Work
         S: * LIST (\\Subscribed) \"/\" INBOX
         S: * STATUS Work (MESSAGES 7 UNSEEN 0)
         S: * STATUS Hidden (HIGHESTMODSEQ 6)
         wait 50
         S: * STATUS Work (HIGHESTMODSEQ 6)
         wait 150
         S: * 4 EXISTS
         wait 150
         S: * LIST () \"/\" Work
         wait 150
         S: * OK [NOTIFICATIONOVERFLOW] too much
         wait 150"
    );
    let (heard, _) = hear("NOTIFY IDLE", &script, TIMES).await;
    assert_eq!(
        heard,
        [
            "listening",
            "Work",
            "INBOX",
            "mailboxes",
            "mailboxes",
            "INBOX+Work"
        ]
    );
}

/// Dovecot does not encode the names in it, neither other letters nor `&`.
#[tokio::test]
async fn names_that_are_not_encoded() {
    let script = format!(
        "C: %a EXAMINE \"INBOX\"
         C: %b {NOTIFY}
         S: * 3 EXISTS
         S: * OK [UIDVALIDITY 1] valid
         S: %a OK [READ-ONLY] open
         S: * STATUS {{5}}
         S: Büro (MESSAGES 7 UNSEEN 0)
         S: %b OK
         C: %c IDLE
         S: + idling
         wait 30
         S: * LIST (\\Subscribed) \"/\" {{5}}
         S: Büro
         S: * LIST (\\Subscribed) \"/\" R&D
         S: * STATUS {{5}}
         S: Büro (MESSAGES 7 UNSEEN 0)
         wait 150
         S: * STATUS {{5}}
         S: Büro (MESSAGES 8 UNSEEN 1)
         wait 150
         S: * STATUS R&D (MESSAGES 1 UNSEEN 1)
         wait 150
         S: * LIST (\\NonExistent) \"/\" R&D
         wait 150"
    );
    let facts = Facts::default();
    facts.set_layout(Layout {
        entries: ["INBOX", "B&APw-ro", "R&-D"]
            .map(|id| entry(id, &["subscribed"]))
            .into(),
        ..Layout::default()
    });
    let scopes = [scope("INBOX", 0), scope("B&APw-ro", 2), scope("R&-D", 2)];
    let (heard, _) = hear_about(&facts, &scopes, "NOTIFY IDLE", &script, TIMES).await;
    assert_eq!(heard, ["listening", "B&APw-ro", "R&-D", "mailboxes"]);
}

#[tokio::test]
async fn notify_is_refused() {
    let script = format!(
        "C: %a EXAMINE \"INBOX\"
         C: %b {NOTIFY}
         S: * 3 EXISTS
         S: %a OK [READ-ONLY] open
         S: %b NO [BADEVENT (MessageNew MessageExpunge)] no
         {}
         C: %d IDLE
         S: + idling
         S: * 4 EXISTS
         wait 100",
        asked_again(""),
    );
    assert_eq!(
        hear("NOTIFY IDLE", &script, TIMES).await.0,
        ["listening", "INBOX"]
    );
}

/// Nothing piles up, and the last change is never lost.
#[tokio::test]
async fn a_slow_listener() {
    let flood: String = (4..2000)
        .map(|n| format!("S: * {n} EXISTS\nS: * STATUS Work (MESSAGES {n})\n"))
        .collect();
    let script = format!(
        "S: * PREAUTH [CAPABILITY IMAP4rev1 IDLE] ready\n{OPEN}C: %b IDLE\nS: + idling\n{flood}wait 500\nS: * 1 EXPUNGE\nwait 1000"
    );
    let server = Scripted::new(&[&script]);
    let pool = Pool::new(connector(server.port, password("secret")));
    let (tx, mut rx) = mpsc::channel(1);
    let facts = facts();
    let scopes = scopes();
    let listen = async {
        assert_eq!(rx.recv().await, Some(RemoteSignal::Listening));
        tokio::time::sleep(Duration::from_millis(400)).await;
        let mut signals = 0;
        while let Ok(Some(RemoteSignal::Changed { scopes })) =
            tokio::time::timeout(Duration::from_millis(400), rx.recv()).await
        {
            signals += 1;
            assert!(scopes.len() <= 2);
        }
        drop(rx);
        signals
    };
    let (ended, signals) = tokio::join!(watch_with(&pool, &facts, &scopes, &tx, TIMES), listen);
    // One in the channel, one for the rest, one for the last.
    assert!((2..=4).contains(&signals), "{signals} signals");
    ended.expect("nobody listens any more, and that is no error");
    server.finish();
}

/// When the account is closed or the connection is needed for something else, listening ends.
#[tokio::test]
async fn told_to_stop() {
    let script = format!(
        "S: * PREAUTH [CAPABILITY IMAP4rev1 IDLE] ready\n{OPEN}C: %b IDLE\nS: + idling\nwait 300"
    );
    let server = Scripted::new(&[&script]);
    let pool = Pool::new(connector(server.port, password("secret")));
    let (tx, mut rx) = mpsc::channel(10);
    let (facts, scopes) = (facts(), scopes());
    let (ended, ()) = tokio::join!(watch_with(&pool, &facts, &scopes, &tx, TIMES), async {
        rx.recv().await;
        pool.close().await;
    });
    assert_eq!(ended.unwrap_err().kind, ErrorKind::Cancelled);
    server.finish();
}
