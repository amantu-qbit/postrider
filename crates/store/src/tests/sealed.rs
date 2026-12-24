//! Subjects that were inside an encryption.

use super::*;
use crate::{BodyText, Content};
use pr_types::ErrorKind;
use pr_types::api::ListReq;

impl Desk {
    /// Encrypted letters, of which everybody sees no more than this.
    async fn put_sealed(&self, letters: &[(Letter, &str)]) -> Vec<MessageId> {
        let mut all = Vec::new();
        for (l, outside) in letters {
            let mut m = self.describe(l, &["Inbox"]);
            m.headers.subject = (*outside).to_owned();
            m.headers.content_type = Some("multipart/encrypted".into());
            m.headers.content_protocol = Some("application/pgp-encrypted".into());
            m.preview = None;
            self.sync("Inbox", vec![Change::Upsert(Box::new(m))]).await;
            let address = vec![self.address(l.n, &["Inbox"])];
            all.push(self.store.resolve(self.account, address).await.unwrap()[0].unwrap());
        }
        all
    }

    async fn download(&self, id: MessageId) {
        let content = Content {
            body: BodyText::default(),
            ..Content::default()
        };
        self.store.set_content(id, content).await.unwrap();
    }

    /// What the rows say, the newest first.
    async fn called(&self, view: View) -> Vec<String> {
        let page = self.store.list(view, 0, 10).await.unwrap();
        page.items.into_iter().map(|r| r.subject).collect()
    }

    async fn found(&self, query: &str) -> Vec<String> {
        let view = View::Search {
            query: query.into(),
            account_id: None,
        };
        let req = ListReq {
            view,
            offset: 0,
            limit: 10,
            preview: false,
        };
        let page = self.store.search(req, Vec::new()).await.unwrap();
        page.items.into_iter().map(|r| r.subject).collect()
    }
}

#[test]
fn lists_and_the_search_know_the_subject_that_was_inside() {
    for shape in SHAPES {
        block_on(async {
            let desk = Desk::new(shape).await;
            let inbox = desk.view("Inbox").await;
            let ids = desk
                .put_sealed(&[
                    (letter(1), "..."),
                    (letter(2), "[...]"),
                    (letter(3), "Re: [...]"),
                ])
                .await;
            let open = desk.put_one(&letter(4), &["Inbox"]).await;
            let mut threads = Vec::new();
            for id in ids.iter().chain([&open]) {
                threads.push(desk.thread_of(*id).await);
            }
            assert_eq!(
                desk.called(inbox.clone()).await,
                ["Subject 4", "Re: [...]", "[...]", "..."],
                "not one conversation"
            );

            // Nobody can look into what is not here.
            assert_eq!(desk.store.sealed(threads.clone()).await.unwrap(), []);
            for id in &ids {
                desk.download(*id).await;
            }
            desk.download(open).await;
            let closed: Vec<_> = (0..3).map(|n| (threads[n], vec![ids[n]])).collect();
            assert_eq!(desk.store.sealed(threads.clone()).await.unwrap(), closed);

            let changes = desk
                .store
                .set_inner_subject(ids[1], "The spare\r\n key")
                .await
                .unwrap();
            assert_eq!(changes.threads[&desk.account], BTreeSet::from([threads[1]]));
            assert_eq!(
                desk.called(inbox.clone()).await,
                ["Subject 4", "Re: [...]", "The spare key", "..."]
            );
            assert_eq!(desk.found("subject:spare").await, ["The spare key"]);
            assert_eq!(desk.store.sealed(vec![threads[1]]).await.unwrap(), []);
            let m = desk.store.message(ids[1]).await.unwrap();
            assert_eq!(
                (&*m.headers.subject, m.inner_subject.as_deref()),
                ("[...]", Some("The spare key"))
            );

            let again = desk
                .store
                .set_inner_subject(ids[1], "The spare key")
                .await
                .unwrap();
            assert!(again.is_empty(), "nothing has changed");
            let wrong = desk
                .store
                .set_inner_subject(open, "Something else")
                .await
                .unwrap();
            assert!(wrong.is_empty(), "this one is not encrypted");
            assert!(
                desk.store
                    .set_inner_subject(MessageId(999), "Gone")
                    .await
                    .unwrap()
                    .is_empty()
            );

            // What the server says about it once more does not matter, unless it is another message by now.
            desk.put_sealed(&[(letter(2).unread(), "[...]")]).await;
            assert_eq!(desk.found("spare").await, ["The spare key"]);
            desk.check().await;

            // The key is gone.
            desk.store
                .set_inner_subject(ids[0], "Tuesday")
                .await
                .unwrap();
            desk.store
                .set_inner_subject(ids[2], "Re: Lighthouse")
                .await
                .unwrap();
            let mut told = BTreeSet::new();
            while let Some(changes) = desk.store.forget_inner_subjects().await.unwrap() {
                told.extend(changes.threads.into_values().flatten());
            }
            assert_eq!(told, threads[..3].iter().copied().collect());
            assert_eq!(
                desk.called(inbox).await,
                ["Subject 4", "Re: [...]", "[...]", "..."]
            );
            assert_eq!(desk.found("spare").await, Vec::<String>::new());
            assert_eq!(desk.store.sealed(threads).await.unwrap(), closed);
            desk.check().await;
        });
    }
}

#[test]
fn an_answer_tells_what_a_conversation_is_about_that_begins_with_something_nobody_can_open() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let ids = desk
            .put_sealed(&[
                (letter(1), "[...]"),
                (letter(2).reply_to(1), "Re: [...]"),
                (letter(3).reply_to(1), "Re: [...]"),
                (letter(4).reply_to(1), "Re: [...]"),
                (letter(5).reply_to(1), "Re: [...]"),
            ])
            .await;
        for id in &ids {
            desk.download(*id).await;
        }
        let thread = desk.thread_of(ids[0]).await;
        let inbox = desk.view("Inbox").await;
        assert_eq!(desk.called(inbox.clone()).await, ["[...]"]);
        // Not all of a long one, for the others are no different.
        assert_eq!(
            desk.store.sealed(vec![thread]).await.unwrap(),
            [(thread, ids[..3].to_vec())]
        );
        desk.store
            .set_inner_subject(ids[1], "Re: The spare key")
            .await
            .unwrap();
        assert_eq!(desk.called(inbox.clone()).await, ["Re: The spare key"]);
        assert_eq!(desk.store.sealed(vec![thread]).await.unwrap(), []);
        desk.store
            .set_inner_subject(ids[0], "The spare key")
            .await
            .unwrap();
        assert_eq!(desk.called(inbox).await, ["The spare key"]);

        let gone = desk.store.sealed(vec![ThreadId(999)]).await.unwrap();
        assert_eq!(gone, [], "a list can be out of date");
        let e = desk.store.message(MessageId(999)).await.unwrap_err();
        assert_eq!(e.kind, ErrorKind::NotFound);
        desk.check().await;
    });
}

/// Nothing that is unwanted is opened without being asked for.
#[test]
fn what_is_in_spam_or_in_the_trash_stays_closed() {
    for shape in SHAPES {
        block_on(async {
            let desk = Desk::new(shape).await;
            let ids = desk
                .put_sealed(&[
                    (letter(1), "..."),
                    (letter(2), "..."),
                    (letter(3).reply_to(2), "Re: ..."),
                ])
                .await;
            for id in &ids {
                desk.download(*id).await;
            }
            let threads = vec![desk.thread_of(ids[0]).await, desk.thread_of(ids[1]).await];
            desk.click(ids[0], "junk").await;
            desk.click(ids[1], "trash").await;
            // The answer in the second conversation is still in the inbox.
            let answer = (threads[1], vec![ids[2]]);
            assert_eq!(
                desk.store.sealed(threads.clone()).await.unwrap(),
                std::slice::from_ref(&answer)
            );
            desk.click(ids[0], "not junk").await;
            assert_eq!(
                desk.store.sealed(threads.clone()).await.unwrap(),
                [(threads[0], vec![ids[0]]), answer.clone()]
            );
            desk.click(ids[2], "trash").await;
            assert_eq!(desk.store.sealed(vec![threads[1]]).await.unwrap(), []);
        });
    }
}

/// Somebody has put another message where this one was, which is about something else.
#[test]
fn another_version_has_another_subject() {
    block_on(async {
        let desk = Desk::new(Shape::Sets).await;
        let sealed = |revision: &str| {
            let mut m = desk.describe(&letter(1), &["Inbox"]);
            m.headers.subject = "...".into();
            m.headers.content_type = Some("multipart/encrypted".into());
            m.revision = Some(revision.into());
            Change::Upsert(Box::new(m))
        };
        desk.sync("Inbox", vec![sealed("a")]).await;
        let at = vec![desk.address(1, &["Inbox"])];
        let id = desk.store.resolve(desk.account, at).await.unwrap()[0].unwrap();
        desk.store
            .set_inner_subject(id, "The spare key")
            .await
            .unwrap();
        let inbox = desk.view("Inbox").await;
        desk.sync("Inbox", vec![sealed("a")]).await;
        assert_eq!(desk.called(inbox.clone()).await, ["The spare key"]);
        desk.sync("Inbox", vec![sealed("b")]).await;
        assert_eq!(desk.called(inbox).await, ["..."]);
        assert_eq!(desk.found("spare").await, Vec::<String>::new());
        desk.check().await;
    });
}
