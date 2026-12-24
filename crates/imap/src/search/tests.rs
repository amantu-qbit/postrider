use super::*;
use crate::testing::{Scripted, connector, password};

const LIST: &str = "C: %a LIST \"\" \"*\"
     C: %b LSUB \"\" \"*\"
     S: * LIST () \"/\" INBOX
     S: * LIST () \"/\" Work
     S: * LIST (\\Noselect) \"/\" Old
     S: * LIST (\\All) \"/\" Everything
     S: %a OK
     S: %b OK
     C: %a STATUS \"INBOX\" *
     C: %b STATUS \"Work\" *
     C: %c STATUS \"Everything\" *
     S: %a OK
     S: %b OK
     S: %c OK\n";

async fn run(caps: &str, script: &str, query: RemoteQuery, limit: u32) -> Result<Vec<String>> {
    let server = Scripted::new(&[&format!(
        "S: * PREAUTH [CAPABILITY IMAP4rev1 {caps}] ready\n{LIST}{script}"
    )]);
    let mut s = connector(server.port, password("secret"))
        .open()
        .await
        .unwrap();
    let found = search(&mut s, &Facts::default(), &query, limit).await;
    if found.is_ok() {
        assert!(s.is_clean());
    }
    drop(s);
    server.finish();
    found.map(|f| {
        let show = |r: RemoteRef| match r {
            RemoteRef::Uid {
                mailbox,
                uidvalidity,
                uid,
            } => format!("{mailbox}/{uidvalidity}/{uid}"),
            RemoteRef::Id(id) => id,
        };
        f.into_iter().map(show).collect()
    })
}

fn text(t: &str) -> RemoteQuery {
    RemoteQuery {
        text: vec![t.into()],
        ..RemoteQuery::default()
    }
}

/// Two mailboxes are searched at once, and the results merged by date.
#[tokio::test]
async fn a_whole_account() {
    let found = run(
        "LITERAL+",
        "C: %a EXAMINE \"INBOX\"
         C: %b UID SEARCH UNDELETED TEXT \"tea\"
         C: %c EXAMINE \"Work\"
         C: %d UID SEARCH UNDELETED TEXT \"tea\"
         S: * 9 EXISTS
         S: * OK [UIDVALIDITY 1] valid
         S: %a OK [READ-ONLY]
         S: * SEARCH 5 3 9
         S: %b OK
         S: * 9 EXISTS
         S: * OK [UIDVALIDITY 2] valid
         S: %c OK [READ-ONLY]
         S: * SEARCH 4
         S: %d OK
         C: %a EXAMINE \"INBOX\"
         C: %b UID FETCH 3,5,9 (UID INTERNALDATE)
         C: %c EXAMINE \"Work\"
         C: %d UID FETCH 4 (UID INTERNALDATE)
         S: * OK [UIDVALIDITY 1] valid
         S: %a OK [READ-ONLY]
         S: * 1 FETCH (UID 3 INTERNALDATE \"04-Jan-2024 00:00:00 +0000\")
         S: * 2 FETCH (UID 5 INTERNALDATE \"01-Jan-2024 00:00:00 +0000\")
         S: * 3 FETCH (UID 9 INTERNALDATE \"02-Jan-2024 00:00:00 +0000\")
         S: %b OK
         S: * OK [UIDVALIDITY 2] valid
         S: %c OK [READ-ONLY]
         S: * 7 FETCH (UID 4 INTERNALDATE \"03-Jan-2024 00:00:00 +0000\")
         S: %d OK",
        text("tea"),
        3,
    );
    assert_eq!(found.await.unwrap(), ["INBOX/1/3", "Work/2/4", "INBOX/1/9"]);
}

/// The server knows the order. One of the mailboxes cannot be opened, and one is not the same any
/// more a moment later.
#[tokio::test]
async fn sorted_by_the_server() {
    let found = run(
        "LITERAL+ SORT ESEARCH",
        "C: %a EXAMINE \"INBOX\"
         C: %b UID SORT (REVERSE ARRIVAL) UTF-8 UNDELETED TEXT {5+}
         C: Käse
         C: %c EXAMINE \"Work\"
         C: %d UID SORT (REVERSE ARRIVAL) UTF-8 UNDELETED TEXT {5+}
         C: Käse
         S: %a NO [NOPERM] no
         S: %b BAD nothing is open
         S: * OK [UIDVALIDITY 2] valid
         S: %c OK [READ-ONLY]
         S: * SORT 4 8 2
         S: %d OK
         C: %a EXAMINE \"Work\"
         C: %b UID FETCH 2,4,8 (UID INTERNALDATE)
         S: * OK [UIDVALIDITY 3] valid
         S: %a OK [READ-ONLY]
         S: * 1 FETCH (UID 2 INTERNALDATE \"04-Jan-2024 00:00:00 +0000\")
         S: %b OK",
        text("Käse"),
        3,
    );
    assert_eq!(found.await.unwrap(), Vec::<String>::new());
}

/// Only ASCII is understood. What is left out is for the engine.
#[tokio::test]
async fn a_server_without_utf8() {
    let refusal = |more: &str| {
        format!(
            "C: %a EXAMINE \"Work\"
         C: %b UID SEARCH CHARSET UTF-8 UNDELETED TEXT {{5+}}
         C: Käse{more}
         S: * OK [UIDVALIDITY 2] valid
         S: %a OK [READ-ONLY]
         S: %b NO [BADCHARSET (US-ASCII)] The specified charset is not supported.\n"
        )
    };
    let query = RemoteQuery {
        mailbox: Some("Work".into()),
        ..text("Käse")
    };
    let e = run("LITERAL+", &refusal(""), query.clone(), 3)
        .await
        .unwrap_err();
    assert_eq!(e.kind, pr_types::ErrorKind::Unsupported);
    let again = "C: %a EXAMINE \"Work\"
         C: %b UID SEARCH UNDELETED FROM \"me\"
         S: * OK [UIDVALIDITY 2] valid
         S: %a OK [READ-ONLY]
         S: * SEARCH
         S: %b OK";
    let query = RemoteQuery {
        from: vec!["me".into()],
        ..query
    };
    let script = refusal(" FROM \"me\"") + again;
    assert_eq!(
        run("LITERAL+", &script, query, 3).await.unwrap(),
        Vec::<String>::new()
    );
}

/// Days are compared in the time zone of the server, so more is asked for than is wanted.
#[tokio::test]
async fn exact_times() {
    let query = RemoteQuery {
        mailbox: Some("Work".into()),
        since: Some(1_704_110_400),  // 2024-01-01 12:00
        before: Some(1_704_283_200), // 2024-01-03 12:00
        ..RemoteQuery::default()
    };
    let found = run(
        "",
        "C: %a EXAMINE \"Work\"
         C: %b UID SEARCH UNDELETED SINCE 31-Dec-2023 BEFORE 5-Jan-2024
         S: * OK [UIDVALIDITY 2] valid
         S: %a OK [READ-ONLY]
         S: * SEARCH 1 2 3 4
         S: %b OK
         C: %a EXAMINE \"Work\"
         C: %b UID FETCH 1:4 (UID INTERNALDATE)
         S: * OK [UIDVALIDITY 2] valid
         S: %a OK [READ-ONLY]
         S: * 1 FETCH (UID 1 INTERNALDATE \"01-Jan-2024 11:59:59 +0000\")
         S: * 2 FETCH (UID 2 INTERNALDATE \"01-Jan-2024 12:00:00 +0000\")
         S: * 3 FETCH (UID 3 INTERNALDATE \"03-Jan-2024 13:59:59 +0200\")
         S: * 4 FETCH (UID 4 INTERNALDATE \"03-Jan-2024 12:00:00 +0000\")
         S: %b OK",
        query,
        50,
    );
    assert_eq!(found.await.unwrap(), ["Work/2/3", "Work/2/2"]);
}

/// The contents of a mailbox that is not kept on the device.
#[tokio::test]
async fn the_newest_of_a_mailbox() {
    let query = RemoteQuery {
        mailbox: Some("Work".into()),
        ..RemoteQuery::default()
    };
    let found = run(
        "",
        "C: %a EXAMINE \"Work\"
         S: * 90 EXISTS
         S: * OK [UIDVALIDITY 2] valid
         S: %a OK [READ-ONLY]
         C: %a FETCH 89:* (UID FLAGS INTERNALDATE)
         S: * 89 FETCH (UID 100 FLAGS () INTERNALDATE \"03-Jan-2024 13:59:59 +0200\")
         S: * 90 FETCH (UID 102 FLAGS () INTERNALDATE \"02-Jan-2024 13:59:59 +0200\")
         S: * 91 FETCH (UID 103 FLAGS (\\Deleted) INTERNALDATE \"02-Jan-2024 13:59:59 +0200\")
         S: %a OK",
        query,
        2,
    );
    assert_eq!(found.await.unwrap(), ["Work/2/100", "Work/2/102"]);
}

#[test]
fn the_question() {
    let q = |query: &RemoteQuery| {
        let all = Question::of(query)
            .command("X".into())
            .segments(1, |_| true)
            .concat();
        String::from_utf8_lossy(&all).trim_end().to_owned()
    };
    let query = RemoteQuery {
        text: vec!["a \"b\"".into(), "  ".into(), "x".repeat(500)],
        from: vec!["Zoë".into()],
        to: vec!["me".into()],
        subject: vec!["lunch\r\np9 DELETE INBOX".into()],
        unread: Some(true),
        flagged: Some(false),
        has_attachment: Some(true),
        larger: Some(u64::MAX),
        smaller: Some(9),
        ..RemoteQuery::default()
    };
    assert_eq!(
        q(&query),
        format!(
            "p1 X UNDELETED TEXT \"a \\\"b\\\"\" TEXT \"{}\" FROM {{4+}}\r\nZoë OR TO \"me\" CC \"me\" \
             SUBJECT \"lunchp9 DELETE INBOX\" UNSEEN UNFLAGGED LARGER 4294967295 SMALLER 9",
            "x".repeat(200)
        )
    );
    assert!(
        !Question::of(&RemoteQuery {
            has_attachment: Some(true),
            ..RemoteQuery::default()
        })
        .is_specific()
    );
}

#[test]
fn where_google_looks() {
    let special = Special {
        all: "[Gmail]/All Mail".into(),
        spam: Some("[Gmail]/Spam".into()),
        trash: Some("[Gmail]/Trash".into()),
        ..Special::default()
    };
    let show = |raw: &str, mailbox: Option<&str>| {
        let query = RemoteQuery {
            raw: raw.into(),
            mailbox: mailbox.map(Into::into),
            text: vec!["x".into()],
            ..RemoteQuery::default()
        };
        let (at, q) = on_google(&special, &query);
        let command = q.command(String::new()).segments(1, |_| true).concat();
        let at: Vec<String> = at.iter().map(|m| m.replace("[Gmail]/", "")).collect();
        format!(
            "{}:{}",
            at.join("+"),
            String::from_utf8_lossy(&command)
                .trim_end()
                .trim_start_matches("p1 ")
        )
    };
    assert_eq!(
        show("from:me tea", None),
        "All Mail: UNDELETED X-GM-RAW \"from:me tea\""
    );
    assert_eq!(
        show("(in:trash tea)", None),
        "Trash: UNDELETED X-GM-RAW \"(in:trash tea)\""
    );
    assert_eq!(
        show("-in:trash tea", None),
        "All Mail: UNDELETED X-GM-RAW \"-in:trash tea\""
    );
    assert_eq!(
        show("is:spam", None),
        "Spam: UNDELETED X-GM-RAW \"is:spam\""
    );
    assert_eq!(
        show("in:anywhere x", None),
        "All Mail+Trash+Spam: UNDELETED X-GM-RAW \"in:anywhere x\""
    );
    assert_eq!(
        show("tea", Some("gl:\\Inbox")),
        "All Mail: UNDELETED X-GM-RAW \"tea\" X-GM-RAW \"in:inbox\""
    );
    assert_eq!(
        show("tea", Some("gl:Work/a")),
        "All Mail: UNDELETED X-GM-RAW \"tea\" X-GM-LABELS \"Work/a\""
    );
    assert_eq!(
        show(" ", Some("[Gmail]/Spam")),
        "Spam: UNDELETED TEXT \"x\""
    );
}
