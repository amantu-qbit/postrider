//! Encrypted mail with real servers: everybody it is meant for can open it, and nobody learns who else got it.

use crate::desk::*;
use crate::sending::{draft, folder, hasty, request, sent_folder, subjects};
use pr_testbed::{Server, Testbed, User};
use pr_types::api::*;
use pr_types::*;
use std::time::Duration;

/// Somebody with a program and a key of their own.
struct Person {
    user: User,
    desk: Desk,
    account: AccountId,
    /// For others.
    key: String,
}

impl Person {
    async fn new(
        tb: &Testbed,
        server: Server,
        tag: &str,
        config: fn(&Testbed, &User) -> AccountConfig,
    ) -> Self {
        let user = tb.user_on(server, tag);
        let desk = Desk::new(tb).await;
        hasty(&desk.engine).await;
        let account = desk.add(&user, config(tb, &user)).await.unwrap();
        let generate = GenerateKeyReq {
            identity_id: account.identities[0].id,
            expires_days: None,
        };
        let own = desk.engine.keys_generate(generate).await.unwrap();
        let export = ExportKeyReq {
            fingerprint: own.fingerprint,
            private: false,
            password: None,
            path: None,
        };
        let key = desk.engine.keys_export(export).await.unwrap();
        Self {
            user,
            desk,
            account: account.id,
            key: key.data.unwrap(),
        }
    }

    async fn knows(&self, other: &Person) {
        let import = ImportKeyReq {
            text: Some(other.key.as_str().into()),
            path: None,
            password: None,
        };
        let got = self.desk.engine.keys_import(import).await.unwrap();
        assert_eq!(got.keys.len(), 1);
    }

    /// The only message in one of their mailboxes, opened.
    async fn reads(&self, role: MailboxRole) -> (Message, MessageBody) {
        let e = &self.desk.engine;
        let list = async || {
            let view = View::Role {
                role,
                account_id: Some(self.account),
                category: None,
            };
            let req = ListReq {
                view,
                offset: 0,
                limit: 10,
                preview: false,
            };
            e.threads_list(req).await.unwrap().items
        };
        self.desk
            .until("a message is here", async || list().await.len() == 1)
            .await;
        let thread_id = list().await[0].id;
        let thread = e.threads_get(ThreadRef { thread_id }).await.unwrap();
        assert_eq!(thread.messages.len(), 1);
        let message = thread.messages.into_iter().next().unwrap();
        let open = BodyReq {
            message_id: message.id,
            load_images: false,
        };
        (message, e.messages_body(open).await.unwrap())
    }
}

async fn between_three(server: Server, config: fn(&Testbed, &User) -> AccountConfig) {
    let Some(tb) = testbed() else { return };
    let me = Person::new(&tb, server, "engine-sealed", config).await;
    let ann = Person::new(&tb, Server::Full, "engine-ann", imap).await;
    let boss = Person::new(&tb, Server::Full, "engine-boss", imap).await;
    me.knows(&ann).await;
    let e = &me.desk.engine;

    let secret = "The treasure is under the apple tree";
    let mut one = draft(e, me.account, &[&ann.user.name], "Our plan").await;
    one.html = format!("<div>{secret}.</div>");
    one.bcc = vec![Address::new(None, &boss.user.name)];
    (one.encrypt, one.sign, one.crypto_chosen) = (true, true, true);
    // To all, or not at all.
    let why = e.compose_send(request(one.clone())).await.unwrap_err();
    assert_eq!(why.kind, ErrorKind::Crypto, "{why:?}");
    assert!(e.outbox_list(Empty {}).await.unwrap().is_empty());
    me.knows(&boss).await;
    let saved = e.drafts_get(DraftRef { draft_id: one.id }).await.unwrap();
    one.rev = saved.rev;
    e.compose_send(request(one)).await.unwrap();

    for who in [&ann, &boss] {
        let (message, body) = who.reads(MailboxRole::Inbox).await;
        assert!(body.html.contains(secret), "{}", body.html);
        assert!(body.security.encrypted && body.security.decrypted);
        assert_eq!(body.subject.as_deref(), Some("Our plan"));
        assert_eq!(message.to[0].email, ann.user.name);
        assert!(message.bcc.is_empty());
        // What the servers on the way have seen.
        let there = folder(&tb, &who.user, "INBOX");
        assert_eq!(there.len(), 1, "one copy for everybody");
        let raw = String::from_utf8_lossy(&there[0].2).into_owned();
        assert!(
            !raw.contains("treasure") && !raw.contains("Our plan"),
            "{raw}"
        );
        let names_boss = raw.contains(&format!("\r\nBcc: {}", boss.user.name))
            || raw.contains(&format!("\r\nTo: {}", boss.user.name));
        assert!(!names_boss, "{raw}");
        if who.user.name == ann.user.name {
            assert!(!raw.contains(&boss.user.name), "{raw}");
        }
    }

    let done = async || e.outbox_list(Empty {}).await.unwrap().is_empty();
    me.desk.until("everything is done", done).await;
    let sent = || {
        let name = sent_folder(&tb, &me.user);
        name.map_or(0, |n| subjects(&tb, &me.user, &n).len())
    };
    me.desk
        .until("there is a copy in Sent", async || sent() > 0)
        .await;
    me.desk.until_idle(me.account).await;
    // For copies that the server puts there by itself.
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(sent(), 1, "one copy in Sent");
    let (message, body) = me.reads(MailboxRole::Sent).await;
    assert_eq!(message.bcc[0].email, boss.user.name);
    assert!(body.html.contains(secret) && body.security.decrypted);
    for p in [&me, &ann, &boss] {
        p.desk.engine.stop().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_encrypted_message_with_a_hidden_recipient() {
    between_three(Server::Full, imap).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_encrypted_message_with_a_hidden_recipient_over_jmap() {
    between_three(Server::Stalwart, jmap).await;
}
