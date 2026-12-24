//! Writing with real servers. A draft wanders between devices and programs: there is always one of it, whoever wrote
//! last, and nobody's words are lost.

use crate::desk::*;
use pr_engine::Engine;
use pr_testbed::imap::{Imap, Value};
use pr_testbed::lag::Lag;
use pr_testbed::{Server, Testbed, User};
use pr_types::api::*;
use pr_types::*;
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

type Config = fn(&Testbed, &User) -> AccountConfig;

const WAYS: [(Server, Config); 4] = [
    (Server::Full, imap),
    (Server::Minimal, imap),
    (Server::Stalwart, imap),
    (Server::Stalwart, jmap),
];
/// The smallest picture there is.
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0\x1f\x15\xc4\x89\0\0\0\nIDATx\x9cc\0\x01\0\0\x05\0\x01\r\n-\xb4\0\0\0\0IEND\xaeB`\x82";

async fn add(d: &Desk, user: &User, config: AccountConfig) -> AccountId {
    let id = d.add(user, config).await.unwrap().id;
    d.until_idle(id).await;
    id
}

async fn start(e: &Engine, from: ComposeFrom) -> Draft {
    e.compose_start(ComposeReq { from }).await.unwrap()
}

pub async fn blank(e: &Engine, from: AccountId) -> Draft {
    let account_id = Some(from);
    start(e, ComposeFrom::Blank { account_id }).await
}

pub async fn save(e: &Engine, draft: &mut Draft) {
    let req = SaveDraftReq {
        draft: draft.clone(),
        force: false,
    };
    let done = e.drafts_save(req).await.unwrap();
    (draft.rev, draft.thread_id) = (done.rev, Some(done.thread_id));
}

pub async fn attach(e: &Engine, to: &Draft, name: &str, data: &[u8]) -> DraftAttachment {
    use base64::Engine as _;
    let source = AttachSource::Bytes {
        name: name.into(),
        mime: String::new(),
        base64: base64::engine::general_purpose::STANDARD.encode(data),
    };
    let req = AttachReq {
        draft_id: to.id,
        source,
        inline: name.ends_with(".png"),
    };
    e.drafts_attach(req).await.unwrap()
}

pub async fn stored(e: &Engine, id: DraftId) -> ApiResult<Draft> {
    e.drafts_get(DraftRef { draft_id: id }).await
}

async fn until_on_server(d: &Desk, id: DraftId) {
    let is_there = async || stored(&d.engine, id).await.unwrap().on_server;
    d.until("the server has the draft", is_there).await;
}

/// What the list of drafts shows: those that were written here, and messages that others have left on the server.
async fn listed(d: &Desk, account: AccountId) -> (Vec<Draft>, Vec<MessageId>) {
    listed_in(d, account, MailboxRole::Drafts).await
}

async fn listed_in(
    d: &Desk,
    account: AccountId,
    role: MailboxRole,
) -> (Vec<Draft>, Vec<MessageId>) {
    let view = View::Role {
        role,
        account_id: Some(account),
        category: None,
    };
    let req = ListReq {
        view,
        offset: 0,
        limit: 50,
        preview: false,
    };
    let (mut drafts, mut messages) = (Vec::new(), Vec::new());
    for t in d.engine.threads_list(req).await.unwrap().items {
        let req = ThreadRef { thread_id: t.id };
        // It can be gone by now.
        if let Ok(t) = d.engine.threads_get(req).await {
            drafts.extend(t.drafts);
            messages.extend(t.messages.iter().map(|m| m.id));
        }
    }
    (drafts, messages)
}

/// Goes on with the draft that contains this text, as soon as it is there.
async fn goes_on(d: &Desk, account: AccountId, text: &str) -> Draft {
    let began = Instant::now();
    let mut seen = BTreeSet::new();
    loop {
        let (drafts, messages) = listed(d, account).await;
        for draft in drafts {
            if draft.html.contains(text) {
                return draft;
            }
            seen.insert(draft.html);
        }
        for message_id in messages {
            let from = ComposeFrom::Continue { message_id };
            seen.insert(match d.engine.compose_start(ComposeReq { from }).await {
                Ok(draft) if draft.html.contains(text) => return draft,
                Ok(draft) => draft.html,
                Err(e) => format!("{e:?}"),
            });
        }
        if began.elapsed() > LIMIT {
            let state = d.state().await;
            panic!(
                "no draft that contains {text:?}, but {seen:?}: {:?} {:?}",
                state.sync, state.mailboxes
            );
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The user does not want to wait until the server is asked again.
async fn news(d: &Desk, account: AccountId) {
    let account_id = Some(account);
    d.engine
        .accounts_sync_now(SyncNowReq { account_id })
        .await
        .unwrap();
}

/// If it was not seen soon enough what has become of it, it is in the trash.
async fn until_gone(d: &Desk, account: AccountId, id: DraftId) {
    let is_gone = async || {
        let (drafts, _) = listed(d, account).await;
        drafts.iter().all(|draft| draft.id != id)
    };
    d.until("the draft is gone", is_gone).await;
}

/// What lies in Drafts on the server.
pub fn lying(tb: &Testbed, user: &User) -> Vec<String> {
    let mut imap = tb.imap(user);
    let folder = imap
        .folders()
        .into_iter()
        .find(|f| f.has_attribute("\\Drafts") || f.name.ends_with("Drafts"));
    let Some(folder) = folder else {
        return Vec::new();
    };
    for _ in 0..100 {
        let all = imap.messages(&folder.name);
        let read = all.iter().map(|m| {
            assert!(m.has_flag("\\Draft"), "{m:?}");
            content(&mut imap, m.uid)
        });
        if let Some(read) = read.collect::<Option<Vec<String>>>() {
            return read;
        }
        // One of them has made room for the next version since they were listed.
    }
    panic!("something always changes in {}", folder.name)
}

/// The message in the folder that was looked at last. `None` if somebody has deleted it since.
fn content(imap: &mut Imap, uid: u32) -> Option<String> {
    let answer = imap.try_command(&format!("UID FETCH {uid} (BODY.PEEK[])"));
    let raw = answer.ok()?.into_iter().find_map(|line| match &line[..] {
        [_, _, Value::List(items)] => {
            let is_name =
                |v: &Value| matches!(v, Value::Text(t) if t.eq_ignore_ascii_case(b"BODY[]"));
            let name = items.iter().position(is_name)?;
            items.get(name + 1).cloned()
        }
        _ => None,
    });
    let raw = raw.filter(|raw| *raw != Value::Nil)?;
    Some(String::from_utf8(raw.bytes().to_vec()).unwrap())
}

async fn on_server(tb: &Testbed, user: &User) -> Vec<String> {
    tokio::task::block_in_place(|| lying(tb, user))
}

/// With a server that needs a moment to delete the old version.
async fn the_only_one(d: &Desk, tb: &Testbed, user: &User, text: &str) -> String {
    let is_alone = async || {
        let all = on_server(tb, user).await;
        all.len() == 1 && all[0].contains(text)
    };
    d.until("there is one version on the server", is_alone)
        .await;
    on_server(tb, user).await.remove(0)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_draft_wanders_between_two_devices() {
    let Some(tb) = testbed() else { return };
    let [a, b, c, d] = WAYS.map(|way| wander(&tb, way));
    tokio::join!(a, b, c, d);
}

async fn wander(tb: &Testbed, (server, config): (Server, Config)) {
    let user = tb.user_on(server, "engine-writes");
    let (mut a, b) = tokio::join!(Desk::new(tb), Desk::new(tb));
    let (at_a, at_b) = tokio::join!(
        add(&a, &user, config(tb, &user)),
        add(&b, &user, config(tb, &user))
    );

    let (ann, bob) = (tb.user("engine-ann"), tb.user("engine-bob"));
    let mut first = blank(&a.engine, at_a).await;
    first.to = vec![Address::new(Some("Ann Ünal"), &ann.name)];
    first.bcc = vec![Address::new(None, &bob.name)];
    first.subject = "Plan für morgen".into();
    let plan = b"the plan\r\nand more".repeat(5000);
    attach(&a.engine, &first, "plän.txt", &plan).await;
    let dot = attach(&a.engine, &first, "dot.png", PNG).await;
    let name = dot.content_id.unwrap();
    first.html = format!("<div>At <b>one</b>?</div><img src=\"cid:{name}\">");
    save(&a.engine, &mut first).await;
    until_on_server(&a, first.id).await;
    let raw = the_only_one(&a, tb, &user, "<b>one</b>").await;
    assert!(raw.contains(&format!("\r\nBcc: {}\r\n", bob.name)), "{raw}");

    let mut second = goes_on(&b, at_b, "<b>one</b>").await;
    assert_eq!(
        (&second.to, &second.bcc, &second.subject),
        (&first.to, &first.bcc, &first.subject)
    );
    let mut files: Vec<(&str, u64, bool)> = second
        .attachments
        .iter()
        .map(|a| (a.name.as_str(), a.size, a.content_id.is_some()))
        .collect();
    files.sort_unstable();
    let expected = [
        ("dot.png", PNG.len() as u64, true),
        ("plän.txt", plan.len() as u64, false),
    ];
    assert_eq!(files, expected);
    // Looking at it has changed nothing.
    assert!(stored(&a.engine, first.id).await.unwrap().on_server);
    assert_eq!(on_server(tb, &user).await, [raw]);

    second.html = second.html.replace("one", "two");
    save(&b.engine, &mut second).await;
    until_on_server(&b, second.id).await;
    let raw = the_only_one(&b, tb, &user, "<b>two</b>").await;
    assert!(raw.contains("dot.png") && raw.contains("image/png"));

    // The first device hears of it, and does not bring its own version back. Not every server announces something.
    news(&a, at_a).await;
    let gone = a.event("the draft was changed elsewhere", |e| match e {
        AppEvent::DraftChanged { draft_id, gone } => (*draft_id == first.id && *gone).then_some(()),
        _ => None,
    });
    gone.await;
    until_gone(&a, at_a, first.id).await;
    // It is clear what has become of it, so it is not kept in the trash.
    let (_, trash) = listed_in(&a, at_a, MailboxRole::Trash).await;
    assert_eq!(trash, [], "{server:?}");
    let mut third = goes_on(&a, at_a, "<b>two</b>").await;
    assert_eq!(third.attachments.len(), 2);

    // It is thrown away on one of them. The interface stores it first.
    save(&a.engine, &mut third).await;
    let discarded = a.engine.drafts_discard(DraftRef { draft_id: third.id });
    let action_id = discarded.await.unwrap().undo.unwrap();
    let is_empty = async || on_server(tb, &user).await.is_empty();
    b.until("nothing is left of it", is_empty).await;
    for (d, account) in [(&a, at_a), (&b, at_b)] {
        news(d, account).await;
        let is_empty = async || {
            let (drafts, messages) = listed(d, account).await;
            drafts.is_empty() && messages.is_empty()
        };
        d.until("nobody shows it any more", is_empty).await;
    }

    // Or perhaps not, and the other one sends it.
    let undo = a.engine.actions_undo(UndoReq { action_id });
    undo.await.unwrap();
    the_only_one(&a, tb, &user, "<b>two</b>").await;
    crate::sending::hasty(&b.engine).await;
    news(&b, at_b).await;
    let last = goes_on(&b, at_b, "<b>two</b>").await;
    let sent = b.engine.compose_send(crate::sending::request(last));
    sent.await.unwrap();
    for who in [&ann, &bob] {
        let raw = the_mail_of(&b, tb, who).await;
        for word in [
            "<b>two</b>",
            "dot.png",
            "image/png",
            "text/plain",
            &ann.name,
        ] {
            assert!(raw.contains(word), "{word} in {raw}");
        }
        // The receiving server notes for whom it was.
        let sent = raw.split_once("\r\nFrom: ").unwrap().1;
        assert!(!sent.contains(&bob.name) && !sent.contains("Bcc"), "{raw}");
    }
    b.until("it is no draft any more", is_empty).await;
    news(&a, at_a).await;
    until_gone(&a, at_a, third.id).await;
    assert!(is_empty().await, "{server:?}");
    let (_, trash) = listed_in(&a, at_a, MailboxRole::Trash).await;
    assert_eq!(trash, [], "{server:?}");
    tokio::join!(a.engine.stop(), b.engine.stop());
}

/// The only message that this user has got.
async fn the_mail_of(d: &Desk, tb: &Testbed, user: &User) -> String {
    let all = || {
        tokio::task::block_in_place(|| {
            let mut imap = tb.imap(user);
            let all = imap.messages("INBOX");
            let raw = all.iter().map(|m| imap.raw("INBOX", m.uid));
            raw.collect::<Vec<_>>()
        })
    };
    d.until("the mail has arrived", async || !all().is_empty())
        .await;
    let mut all = all();
    assert_eq!(all.len(), 1);
    String::from_utf8(all.remove(0)).unwrap()
}

/// One of them had no connection for a while. Nobody can tell which version is the right one.
#[tokio::test(flavor = "multi_thread")]
async fn both_versions_stay_if_two_devices_have_changed_a_draft() {
    let Some(tb) = testbed() else { return };
    let user = tb.user("engine-writes");
    let line = Lag::to((tb.host(), tb.full().imaps));
    let mut config = imap(&tb, &user);
    config.incoming = Incoming::Imap {
        server: server(tb.host(), line.port(), &user.name),
    };
    let (a, b) = tokio::join!(Desk::new(&tb), Desk::new(&tb));
    let (at_a, at_b) = tokio::join!(add(&a, &user, config), add(&b, &user, imap(&tb, &user)));
    let mut first = blank(&a.engine, at_a).await;
    first.html = "<div>Version one</div>".into();
    save(&a.engine, &mut first).await;
    until_on_server(&a, first.id).await;
    let mut second = goes_on(&b, at_b, "Version one").await;

    line.set_online(false);
    first.html = "<div>Version of the first</div>".into();
    save(&a.engine, &mut first).await;
    second.html = "<div>Version of the second</div>".into();
    save(&b.engine, &mut second).await;
    until_on_server(&b, second.id).await;
    the_only_one(&b, &tb, &user, "of the second").await;
    // Long enough for the first one to queue its version as well.
    tokio::time::sleep(Duration::from_secs(6)).await;
    line.set_online(true);
    a.engine.wake();

    let both = async || {
        let all = on_server(&tb, &user).await;
        all.len() == 2 && all.iter().any(|raw| raw.contains("of the first"))
    };
    a.until("the server has both", both).await;
    until_on_server(&a, first.id).await;
    goes_on(&a, at_a, "of the second").await;
    goes_on(&b, at_b, "of the first").await;
    assert_eq!(on_server(&tb, &user).await.len(), 2);
    let kept = stored(&a.engine, first.id).await.unwrap();
    assert!(kept.html.contains("of the first"));
    tokio::join!(a.engine.stop(), b.engine.stop());
}

/// Its drafts can be changed only as a whole, as those of every program.
#[tokio::test(flavor = "multi_thread")]
async fn a_draft_of_another_program_is_continued_and_deleted_there() {
    let Some(tb) = testbed() else { return };
    let user = tb.user_on(Server::Minimal, "engine-writes");
    let raw = "From: Anna <anna@minimal.test>\r\nTo: Ann <ann@example.org>\r\nSubject: Plan\r\n\
               Message-ID: <1@elsewhere>\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\
               Content-Transfer-Encoding: 8bit\r\n\r\nDas wäre gut.\r\n";
    let folder = {
        let mut imap = tb.imap(&user);
        let all = imap.folders();
        let known = all.iter().find(|f| f.name.ends_with("Drafts"));
        let name = known.map_or("INBOX.Drafts".to_owned(), |f| f.name.clone());
        if known.is_none() {
            imap.create(&name);
        }
        imap.append(&name, raw.as_bytes(), &["\\Draft", "\\Seen"], None);
        name
    };
    let mut d = Desk::new(&tb).await;
    let account = add(&d, &user, imap(&tb, &user)).await;
    let mut draft = goes_on(&d, account, "Das wäre gut.").await;
    assert!(draft.plain_text);
    assert_eq!(on_server(&tb, &user).await, [raw]);
    draft.html = "<div>Das wäre sehr gut.</div>".into();
    save(&d.engine, &mut draft).await;
    until_on_server(&d, draft.id).await;
    the_only_one(&d, &tb, &user, "sehr gut").await;

    // One that was thrown away there goes here, too, but not for good: perhaps the server has lost it.
    d.forget_events().await;
    tokio::task::block_in_place(|| {
        let mut imap = tb.imap(&user);
        let uids = imap.uids(&folder);
        imap.store(&folder, &uids, "+FLAGS", &["\\Deleted"]);
        imap.expunge(&folder, &uids);
    });
    // This server announces nothing.
    news(&d, account).await;
    let gone = d.event("the draft was deleted elsewhere", |e| match e {
        AppEvent::DraftChanged { draft_id, gone } => (*draft_id == draft.id && *gone).then_some(()),
        _ => None,
    });
    gone.await;
    until_gone(&d, account, draft.id).await;
    assert_eq!(on_server(&tb, &user).await.len(), 0);
    let (_, trash) = listed_in(&d, account, MailboxRole::Trash).await;
    let [message_id] = trash[..] else {
        panic!("{trash:?}")
    };
    let mut again = start(&d.engine, ComposeFrom::EditAsNew { message_id }).await;
    assert!(again.html.contains("sehr gut"), "{again:?}");
    again.html = "<div>Das ist sehr gut.</div>".into();
    save(&d.engine, &mut again).await;
    until_on_server(&d, again.id).await;
    the_only_one(&d, &tb, &user, "ist sehr gut").await;
    d.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_last_words_before_the_end_arrive_at_the_next_start_at_the_latest() {
    let Some(tb) = testbed() else { return };
    let user = tb.user_on(Server::Stalwart, "engine-writes");
    let mut d = Desk::new(&tb).await;
    let account = add(&d, &user, jmap(&tb, &user)).await;
    let mut draft = blank(&d.engine, account).await;
    draft.html = "<div>Last words</div>".into();
    attach(&d.engine, &draft, "large.bin", &vec![7; 5_000_000]).await;
    save(&d.engine, &mut draft).await;
    // Nobody waits for drafts.
    let began = Instant::now();
    let left = d.engine.app_prepare_quit(PrepareQuitReq { wait_secs: 10 });
    assert!(left.await.unwrap().is_empty());
    let took = began.elapsed();
    assert!(took < Duration::from_secs(3), "{took:?}");
    d.restart().await;
    until_on_server(&d, draft.id).await;
    the_only_one(&d, &tb, &user, "Last words").await;
    d.engine.stop().await;
}

/// It collects mail for somebody and has no folders.
#[tokio::test(flavor = "multi_thread")]
async fn drafts_of_a_drop_box_stay_here() {
    let Some(tb) = testbed() else { return };
    let user = tb.user("engine-writes");
    let mut d = Desk::new(&tb).await;
    let account = add(&d, &user, pop3(&tb, &user)).await;
    let mut draft = blank(&d.engine, account).await;
    draft.html = "<div>Only here</div>".into();
    attach(&d.engine, &draft, "plan.txt", b"the plan").await;
    save(&d.engine, &mut draft).await;
    tokio::time::sleep(Duration::from_secs(7)).await;
    d.restart().await;
    let kept = stored(&d.engine, draft.id).await.unwrap();
    assert!(!kept.on_server && kept.html.contains("Only here"));
    assert_eq!(kept.attachments.len(), 1);
    assert_eq!(on_server(&tb, &user).await.len(), 0);
    d.engine.stop().await;
}

/// The files of a message that lies on the server go into the draft, and from there to another device.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_is_forwarded_with_its_files() {
    let Some(tb) = testbed() else { return };
    let user = tb.user("engine-writes");
    let line = |n: usize| format!("line {n} of a long file\r\n");
    let long: String = (0..40_000).map(line).collect();
    let raw = format!(
        "From: Max <max@example.com>\r\nTo: Anna <{}>\r\nSubject: Report\r\nMessage-ID: <r1@example.com>\r\n\
         MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=x\r\n\r\n--x\r\nContent-Type: text/plain\r\n\r\n\
         Here it is.\r\n--x\r\nContent-Type: text/plain; name=long.txt\r\n\
         Content-Disposition: attachment; filename=long.txt\r\n\r\n{long}\r\n--x--\r\n",
        user.name
    );
    tokio::task::block_in_place(|| tb.deliver(&user, raw.as_bytes()));
    let d = Desk::new(&tb).await;
    let account = add(&d, &user, imap(&tb, &user)).await;
    d.until_inbox(account, 1).await;
    let view = View::All {
        account_id: Some(account),
    };
    let req = ListReq {
        view,
        offset: 0,
        limit: 1,
        preview: false,
    };
    let row = d.engine.threads_list(req).await.unwrap().items.remove(0);
    let req = ThreadRef { thread_id: row.id };
    let message_id = d.engine.threads_get(req).await.unwrap().messages[0].id;

    let all = ComposeFrom::Reply {
        message_id,
        all: true,
    };
    let answer = start(&d.engine, all).await;
    assert_eq!(answer.to, [Address::new(Some("Max"), "max@example.com")]);
    assert_eq!(answer.subject, "Re: Report");
    assert!(answer.quote_html.unwrap().contains("Here it is."));
    let forward = ComposeFrom::Forward {
        message_id,
        as_attachment: false,
    };
    let mut draft = start(&d.engine, forward).await;
    let [file] = &draft.attachments[..] else {
        panic!("{:?}", draft.attachments)
    };
    assert_eq!(
        (file.name.as_str(), file.size),
        ("long.txt", long.len() as u64)
    );
    save(&d.engine, &mut draft).await;
    until_on_server(&d, draft.id).await;
    let copy = the_only_one(&d, &tb, &user, "Here it is.").await;
    assert!(
        copy.contains("\r\nReferences: <r1@example.com>\r\n"),
        "{copy}"
    );
    assert!(copy.contains("Subject: Fwd: Report\r\n"));
    let there = copy.replace("\r\n", "");
    let lines = long.replace("\r\n", "");
    // As it is, or in base64.
    let encoded = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &long);
    assert!(
        there.contains(&lines) || there.contains(&encoded),
        "{}",
        &copy[..3000]
    );
    d.engine.stop().await;
}
