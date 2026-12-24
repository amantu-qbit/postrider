use super::*;
use crate::testing::{Scripted, connector, password};
use pr_types::{MailboxKind, MailboxRole};

/// Runs `list` against a server that has these capabilities and follows this script.
async fn listed(caps: &str, script: &str) -> (Vec<RemoteMailbox>, Facts) {
    let (list, facts) = tried(caps, script).await;
    (list.unwrap(), facts)
}
async fn tried(caps: &str, script: &str) -> (Result<Vec<RemoteMailbox>>, Facts) {
    let script = format!(
        "S: * OK [CAPABILITY IMAP4rev1 SASL-IR AUTH=PLAIN] ready
        C: %a AUTHENTICATE PLAIN *
        S: %a OK [CAPABILITY IMAP4rev1 {caps}] in
        {script}"
    );
    let server = Scripted::new(&[&script]);
    let c = connector(server.port, password("secret"));
    let mut s = c.open().await.unwrap();
    let facts = Facts::default();
    let list = list(&mut s, &facts).await;
    drop(s);
    server.finish();
    (list, facts)
}

/// `a/b role S(electable) U(subscribed)`, and in brackets what else there is.
fn show(list: &[RemoteMailbox]) -> Vec<String> {
    list.iter()
        .map(|m| {
            let mut out = m.path.join("/");
            out += m.role.map_or("", |r| match r {
                MailboxRole::Inbox => " inbox",
                MailboxRole::Sent => " sent",
                MailboxRole::Trash => " trash",
                MailboxRole::Drafts => " drafts",
                MailboxRole::Junk => " junk",
                MailboxRole::All => " all",
                _ => " other",
            });
            out += if m.selectable { " S" } else { " -" };
            out += if m.subscribed { "U" } else { "-" };
            if m.kind == MailboxKind::Label {
                out += "L";
            }
            if let Some(p) = &m.parent {
                out += &format!(" <{p}>");
            }
            if let Some(id) = &m.stable_id {
                out += &format!(" {id}");
            }
            if let (Some(t), Some(u)) = (m.total, m.unread) {
                out += &format!(" {u}/{t}");
            }
            out
        })
        .collect()
}

#[tokio::test]
async fn everything_in_one_command() {
    let (list, facts) = listed(
        "LIST-EXTENDED LIST-STATUS SPECIAL-USE NAMESPACE CONDSTORE OBJECTID",
        r#"C: %a LIST "" "*" RETURN (SUBSCRIBED CHILDREN SPECIAL-USE STATUS (MESSAGES UNSEEN UIDNEXT UIDVALIDITY HIGHESTMODSEQ MAILBOXID))
        C: %b NAMESPACE
        S: * LIST (\Subscribed \HasNoChildren \Sent) "/" "Sent"
        S: * STATUS "Sent" (MESSAGES 7 UNSEEN 0 UIDNEXT 8 UIDVALIDITY 100 HIGHESTMODSEQ 5 MAILBOXID (F1))
        S: * LIST (\Subscribed \HasChildren) "/" "INBOX"
        S: * STATUS "INBOX" (MESSAGES 3 UNSEEN 1 UIDNEXT 4 UIDVALIDITY 100 HIGHESTMODSEQ 9 MAILBOXID (F2))
        S: * LIST (\NonExistent \HasChildren) "/" "Kunden"
        S: * LIST (\HasNoChildren) "/" "Kunden/M&APw-ller"
        S: * LIST (\Subscribed) "/" "INBOX/below"
        S: * LIST (\Subscribed \Sent) "/" "Old Sent"
        S: %a OK done
        S: * NAMESPACE (("" "/")) NIL NIL
        S: %b OK done"#,
    )
    .await;
    assert_eq!(
        show(&list),
        [
            "INBOX inbox SU 1/3",
            "INBOX/below SU <INBOX>",
            "Kunden --",
            "Kunden/Müller S- <Kunden>",
            "Old Sent SU",
            "Sent sent SU id:F1 0/7",
        ]
    );
    assert!(
        !list[0].can_rename && !list[5].can_delete && list[4].can_delete && !list[2].can_rename
    );
    assert_eq!(facts.status("INBOX").and_then(|s| s.modseq), Some(9));
}

#[tokio::test]
async fn an_old_server_with_a_prefix() {
    let (list, facts) = listed(
        "NAMESPACE",
        r##"C: %a LIST "" "*"
        C: %b LSUB "" "*"
        C: %c NAMESPACE
        S: * LIST (\Unmarked \HasChildren) "." "INBOX"
        S: * LIST (\HasNoChildren) "." "INBOX.Sent"
        S: * LIST (\HasNoChildren) "." "INBOX.Work.a"
        S: %a OK LIST completed
        S: * LSUB (\HasNoChildren) "." "INBOX.Sent"
        S: * LSUB (\Noselect) "." "INBOX.Work"
        S: %b OK LSUB completed
        S: * NAMESPACE (("INBOX." ".")) NIL (("#shared." ".")("#news." "."))
        S: %c OK NAMESPACE completed.
        C: %a LIST "" "#shared.*"
        C: %b LSUB "" "#shared.*"
        S: * LIST (\HasNoChildren) "." "#shared.team.x"
        S: %a OK
        S: %b OK
        C: %a STATUS "INBOX" (MESSAGES UNSEEN UIDNEXT UIDVALIDITY)
        C: %b STATUS "INBOX.Sent" (MESSAGES UNSEEN UIDNEXT UIDVALIDITY)
        C: %c STATUS "INBOX.Work.a" (MESSAGES UNSEEN UIDNEXT UIDVALIDITY)
        C: %d STATUS "#shared.team.x" (MESSAGES UNSEEN UIDNEXT UIDVALIDITY)
        S: * STATUS "INBOX" (MESSAGES 1 UNSEEN 1 UIDNEXT 2 UIDVALIDITY 7)
        S: %a OK
        S: * STATUS "INBOX.Sent" (MESSAGES 2 UNSEEN 0 UIDNEXT 9 UIDVALIDITY 8)
        S: %b OK
        S: * STATUS "INBOX.Work.a" (MESSAGES 2 UNSEEN 0 UIDNEXT 9 UIDVALIDITY 9)
        S: %c OK
        S: %d NO Permission denied"##,
    )
    .await;
    assert_eq!(
        show(&list),
        [
            "INBOX inbox SU 1/1",
            "#shared -U",
            "#shared/team -U <#shared>",
            "#shared/team/x S- <#shared.team>",
            "Sent SU uv:8 0/2",
            "Work -U",
            "Work/a S- <INBOX.Work> uv:9 0/2",
        ]
    );
    let layout = facts.layout().unwrap();
    assert_eq!(
        layout.namespace_of("INBOX.x").map(|n| n.prefix.as_str()),
        Some("INBOX.")
    );
}

#[tokio::test]
async fn announced_but_not_understood() {
    let (list, _) = listed(
        "LIST-EXTENDED LIST-STATUS",
        r#"C: %a LIST "" "*" RETURN (SUBSCRIBED CHILDREN STATUS *
        S: %a BAD Command Error. 12
        C: %a LIST "" "*" RETURN (SUBSCRIBED CHILDREN)
        S: %a BAD Command Error. 12
        C: %a LIST "" "*"
        C: %b LSUB "" "*"
        S: * LIST (\HasNoChildren) "/" INBOX
        S: * LIST (\HasNoChildren) "/" "Entwürfe"
        S: * LIST (\HasNoChildren) "/" "Rechnungen"
        S: %a OK LIST completed.
        S: %b BAD LSUB is not supported.
        C: %a STATUS "INBOX" *
        S: * STATUS INBOX (MESSAGES 1 UNSEEN 1 UIDNEXT 2 UIDVALIDITY 1)
        S: %a OK
        C: %b STATUS {9}
        S: +
        C: Entwürfe (MESSAGES UNSEEN UIDNEXT UIDVALIDITY)
        C: %c STATUS "Rechnungen" *
        S: * STATUS {9}
        S| Entwürfe (MESSAGES 1 UNSEEN 0 UIDNEXT 2 UIDVALIDITY 1)\r\n
        S: %b OK
        S: * STATUS Rechnungen (MESSAGES 1 UNSEEN 0 UIDNEXT 2 UIDVALIDITY 1)
        S: %c OK"#,
    )
    .await;
    // One UIDVALIDITY for all of them tells nothing.
    assert_eq!(
        show(&list),
        ["INBOX inbox SU 1/1", "Entwürfe SU 0/1", "Rechnungen SU 0/1"]
    );
}

/// It would look as if the user had subscribed to everything there is, public folders as well.
#[tokio::test]
async fn subscriptions_that_cannot_be_read_now_are_asked_for_again() {
    let (list, _) = tried(
        "",
        r#"C: %a LIST "" "*"
        C: %b LSUB "" "*"
        S: * LIST () "/" "INBOX"
        S: * LIST () "/" "Public"
        S: %a OK
        S: %b NO [UNAVAILABLE] Try again in a moment"#,
    )
    .await;
    assert!(list.unwrap_err().is_transient());
}

#[tokio::test]
async fn servers_without_namespaces_and_inbox() {
    let (list, _) = listed(
        "",
        r#"C: %a LIST "" "*"
        C: %b LSUB "" "*"
        S: * LIST () "/" "INBOX/Sent"
        S: * LIST () "/" "INBOX/Trash/"
        S: * LIST () "/" "INBOX/Trash/"
        S: * LIST () NIL ""
        S: %a OK
        S: %b OK
        C: %a STATUS *
        C: %b STATUS *
        S: %a NO
        S: %b NO"#,
    )
    .await;
    assert_eq!(show(&list), ["INBOX inbox SU", "Sent SU", "Trash SU"]);
}

#[tokio::test]
async fn google() {
    let script = r#"C: %a LIST "" "*" RETURN (SUBSCRIBED CHILDREN SPECIAL-USE)
        S: * LIST (\HasNoChildren) "/" "INBOX"
        S: * LIST (\HasChildren \Noselect) "/" "[Gmail]"
        S: * LIST (\All \HasNoChildren) "/" "[Gmail]/Alle Nachrichten"
        S: * LIST (\Drafts \HasNoChildren) "/" "[Gmail]/Entw&APw-rfe"
        S: * LIST (\HasNoChildren \Important) "/" "[Gmail]/Wichtig"
        S: * LIST (\HasNoChildren \Sent) "/" "[Gmail]/Gesendet"
        S: * LIST (\HasNoChildren \Junk) "/" "[Gmail]/Spam"
        S: * LIST (\Flagged \HasNoChildren) "/" "[Gmail]/Markiert"
        S: * LIST (\HasNoChildren \Trash) "/" "[Gmail]/Papierkorb"
        S: * LIST (\HasChildren) "/" "Work"
        S: * LIST (\HasNoChildren) "/" "Work/&ZeVnLIqe-"
        S: %a OK Success"#;
    let (list, facts) = listed("X-GM-EXT-1 LIST-EXTENDED SPECIAL-USE", script).await;
    assert_eq!(
        show(&list),
        [
            "Inbox inbox SUL",
            "Alle Nachrichten all SU gm:all",
            "Entwürfe drafts SUL",
            "Gesendet sent SUL",
            "Papierkorb trash SU gm:trash",
            "Spam junk SU gm:spam",
            "Work SUL",
            "Work/日本語 SUL <gl:Work>",
        ]
    );
    let special = facts.layout().unwrap().google.clone().unwrap();
    assert_eq!(
        special.folder_of("gl:Work/&ZeVnLIqe-"),
        Some("Work/&ZeVnLIqe-")
    );
    assert_eq!(
        special.folder_of("gl:\\Draft"),
        Some("[Gmail]/Entw&APw-rfe")
    );
    assert_eq!(
        special.folder_of("[Gmail]/Papierkorb"),
        Some("[Gmail]/Papierkorb")
    );
}

#[tokio::test]
async fn google_without_all_mail_has_folders() {
    let (list, facts) = listed(
        "X-GM-EXT-1 LIST-EXTENDED SPECIAL-USE LIST-STATUS",
        r#"C: %a LIST "" "*" RETURN (SUBSCRIBED CHILDREN SPECIAL-USE STATUS *
        S: * LIST (\HasNoChildren) "/" "INBOX"
        S: * STATUS "INBOX" (MESSAGES 1 UNSEEN 1 UIDNEXT 2 UIDVALIDITY 1)
        S: * LIST (\HasChildren \Noselect) "/" "[Gmail]"
        S: * LIST (\HasNoChildren \Sent) "/" "[Gmail]/Sent Mail"
        S: * STATUS "[Gmail]/Sent Mail" (MESSAGES 1 UNSEEN 1 UIDNEXT 2 UIDVALIDITY 5)
        S: %a OK Success"#,
    )
    .await;
    assert_eq!(
        show(&list),
        [
            "INBOX inbox SU 1/1",
            "[Gmail] -U",
            "[Gmail]/Sent Mail sent SU <[Gmail]> uv:5 1/1"
        ]
    );
    assert!(facts.layout().unwrap().google.is_none());
}

#[test]
fn hostile_names() {
    let deep = "a/".repeat(400) + "b";
    let entries: Vec<Entry> = [deep.as_str(), "/", "//", "INBOX", "x/y"]
        .iter()
        .map(|id| Entry {
            id: (*id).into(),
            delimiter: Some('/'),
            attributes: Vec::new(),
        })
        .collect();
    let layout = Layout {
        namespaces: vec![Namespace {
            delimiter: Some('/'),
            personal: true,
            ..Namespace::default()
        }],
        ..Layout::default()
    };
    let list = build::mailboxes(&entries, None, &layout, |_| None);
    assert_eq!(
        show(&list),
        ["INBOX inbox SU", "/ SU", "// SU", "x -U", "x/y SU <x>"]
    );
}

/// Proton Mail Bridge, with what `internal/services/imapservice` in its source code gives the mailboxes. None of
/// the extensions for lists is there.
#[tokio::test]
async fn folders_and_labels_of_proton() {
    let (list, _) = listed(
        "ID IDLE MOVE UIDPLUS UNSELECT",
        r#"C: %a LIST "" "*"
        C: %b LSUB "" "*"
        S: * LIST (\All \Noinferiors \Unmarked) "/" "All Mail"
        S: * LIST (\Archive \Noinferiors \Unmarked) "/" "Archive"
        S: * LIST (\Drafts \Noinferiors \Unmarked) "/" "Drafts"
        S: * LIST (\Noselect \Unmarked) "/" "Folders"
        S: * LIST (\Unmarked) "/" "Folders/Club"
        S: * LIST (\Unmarked) "/" "Folders/Club/2026"
        S: * LIST (\Noinferiors \Marked) "/" "INBOX"
        S: * LIST (\Noselect \Unmarked) "/" "Labels"
        S: * LIST (\Unmarked) "/" "Labels/Urgent"
        S: * LIST (\Noinferiors \Sent \Unmarked) "/" "Sent"
        S: * LIST (\Junk \Noinferiors \Unmarked) "/" "Spam"
        S: * LIST (\Flagged \Noinferiors \Unmarked) "/" "Starred"
        S: * LIST (\Noinferiors \Trash \Unmarked) "/" "Trash"
        S: %a OK LIST
        S: %b OK LSUB
        C: %a STATUS "All Mail" (MESSAGES UNSEEN UIDNEXT UIDVALIDITY)
        C: %b STATUS "Archive" (MESSAGES UNSEEN UIDNEXT UIDVALIDITY)
        C: %c STATUS "Drafts" (MESSAGES UNSEEN UIDNEXT UIDVALIDITY)
        C: %d STATUS "Folders/Club" (MESSAGES UNSEEN UIDNEXT UIDVALIDITY)
        C: %e STATUS "Folders/Club/2026" (MESSAGES UNSEEN UIDNEXT UIDVALIDITY)
        C: %f STATUS "INBOX" (MESSAGES UNSEEN UIDNEXT UIDVALIDITY)
        C: %g STATUS "Labels/Urgent" (MESSAGES UNSEEN UIDNEXT UIDVALIDITY)
        C: %h STATUS "Sent" (MESSAGES UNSEEN UIDNEXT UIDVALIDITY)
        C: %i STATUS "Spam" (MESSAGES UNSEEN UIDNEXT UIDVALIDITY)
        C: %j STATUS "Starred" (MESSAGES UNSEEN UIDNEXT UIDVALIDITY)
        C: %k STATUS "Trash" (MESSAGES UNSEEN UIDNEXT UIDVALIDITY)
        S: * STATUS "All Mail" (MESSAGES 1 UNSEEN 0 UIDNEXT 2 UIDVALIDITY 7)
        S: %a OK
        S: * STATUS "Archive" (MESSAGES 1 UNSEEN 0 UIDNEXT 2 UIDVALIDITY 7)
        S: %b OK
        S: * STATUS "Drafts" (MESSAGES 1 UNSEEN 0 UIDNEXT 2 UIDVALIDITY 7)
        S: %c OK
        S: * STATUS "Folders/Club" (MESSAGES 1 UNSEEN 0 UIDNEXT 2 UIDVALIDITY 7)
        S: %d OK
        S: * STATUS "Folders/Club/2026" (MESSAGES 1 UNSEEN 0 UIDNEXT 2 UIDVALIDITY 7)
        S: %e OK
        S: * STATUS "INBOX" (MESSAGES 1 UNSEEN 0 UIDNEXT 2 UIDVALIDITY 7)
        S: %f OK
        S: * STATUS "Labels/Urgent" (MESSAGES 1 UNSEEN 0 UIDNEXT 2 UIDVALIDITY 7)
        S: %g OK
        S: * STATUS "Sent" (MESSAGES 1 UNSEEN 0 UIDNEXT 2 UIDVALIDITY 7)
        S: %h OK
        S: * STATUS "Spam" (MESSAGES 1 UNSEEN 0 UIDNEXT 2 UIDVALIDITY 7)
        S: %i OK
        S: * STATUS "Starred" (MESSAGES 1 UNSEEN 0 UIDNEXT 2 UIDVALIDITY 7)
        S: %j OK
        S: * STATUS "Trash" (MESSAGES 1 UNSEEN 0 UIDNEXT 2 UIDVALIDITY 7)
        S: %k OK"#,
    )
    .await;
    assert_eq!(
        show(&list),
        [
            "INBOX inbox SU 0/1",
            "All Mail all SU 0/1",
            "Archive other SU 0/1",
            "Drafts drafts SU 0/1",
            "Folders -U",
            "Folders/Club SU <Folders> 0/1",
            "Folders/Club/2026 SU <Folders/Club> 0/1",
            "Labels -U",
            "Labels/Urgent SU <Labels> 0/1",
            "Sent sent SU 0/1",
            "Spam junk SU 0/1",
            "Starred other SU 0/1",
            "Trash trash SU 0/1",
        ]
    );
    assert_eq!(
        (list[2].role, list[11].role),
        (Some(MailboxRole::Archive), Some(MailboxRole::Flagged))
    );
    // What repeats the others is not fetched again. Labels are, because that is how one learns about them.
    let scopes: Vec<_> = crate::scopes::scopes(&list, crate::scopes::Hearing::Nothing)
        .into_iter()
        .map(|s| s.id)
        .collect();
    for id in [
        "INBOX",
        "Archive",
        "Drafts",
        "Sent",
        "Folders/Club/2026",
        "Labels/Urgent",
    ] {
        assert!(scopes.iter().any(|s| s == id), "{id}: {scopes:?}");
    }
    for id in ["All Mail", "Starred", "Folders", "Labels"] {
        assert!(scopes.iter().all(|s| s != id), "{id}: {scopes:?}");
    }
}
