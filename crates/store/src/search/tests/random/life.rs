//! What happens to the mailboxes.

use super::*;

impl World {
    pub(super) async fn arrive(&mut self, dice: &mut StdRng, account: AccountId, n: usize) {
        let (mut letters, mut mails) = (Vec::new(), Vec::new());
        for _ in 0..n {
            let labels: &[&[&str]] = &[
                &["inbox"],
                &["inbox", "work"],
                &["work/special offers", "to do"],
                &[],
                &["sent"],
                &["trash"],
                &["junk"],
                &["trash", "work"],
            ];
            let folders: &[&[&str]] = &[
                &["inbox"],
                &["inbox"],
                &["projects/alpha"],
                &["archive"],
                &["sent"],
                &["trash"],
                &["junk"],
            ];
            let places = pick(
                dice,
                if account == self.home.me {
                    labels
                } else {
                    folders
                },
            );
            let people = [
                people(dice, 1),
                people(dice, 2),
                people(dice, 1),
                people(dice, 1),
            ];
            let (subject, text) = (words(dice, 3), words(dice, 6));
            let mut files: Vec<String> = (0..2).map(|_| pick(dice, FILES).to_owned()).collect();
            files.truncate(dice.random_range(0..5));
            files.retain(|_| dice.random_bool(0.4));
            let mid = format!("Id{}@example.net", dice.random::<u32>());
            let (encrypted, has_text) = (dice.random_bool(0.1), dice.random_bool(0.5));
            let has_preview = dice.random_bool(0.5);
            let list = if dice.random_bool(0.2) {
                "dev.foo-bar.example"
            } else {
                ""
            };
            let delivered = if dice.random_bool(0.2) {
                vec!["x@example.net".to_owned()]
            } else {
                Vec::new()
            };

            let mut l = letter(&subject)
                .at(places)
                .size(dice.random_range(0..4) * 1000);
            l = l.received(NOW - dice.random_range(1..12) * DAY / 2);
            for flag in [Flags::SEEN, Flags::FLAGGED, Flags::IMPORTANT] {
                if dice.random_bool(0.3) {
                    l.0.flags.set |= flag;
                }
            }
            l = l.category(if dice.random_bool(0.3) {
                Category::Social
            } else {
                Category::Primary
            });
            let h = &mut l.0.headers;
            [h.from, h.to, h.cc, h.bcc] = people.clone();
            h.message_id = Some(mid.clone());
            (h.list_id, h.delivered_to) = (
                Some(list.to_owned()).filter(|l| !l.is_empty()),
                delivered.clone(),
            );
            let files_known = has_text || dice.random_bool(0.5);
            if encrypted {
                h.content_type = Some("multipart/encrypted".into());
                h.content_protocol = Some("application/pgp-encrypted".into());
            }
            if has_text {
                l = if dice.random() {
                    l.text(&text)
                } else {
                    l.html(&format!("<p>{text}</p>"))
                };
            } else if has_preview {
                l = l.preview(&text);
            }
            if files_known {
                for f in &files {
                    l = l.file(f);
                }
            }
            letters.push(l);
            mails.push(Mail {
                subject,
                people,
                delivered: delivered
                    .into_iter()
                    .map(|email| Address { name: None, email })
                    .collect(),
                list: list.into(),
                mid,
                seen: if (has_text || has_preview) && !encrypted {
                    text.clone()
                } else {
                    String::new()
                },
                text: if encrypted { String::new() } else { text },
                text_known: has_text || encrypted,
                // Without any, nobody can tell whether they are just not known yet.
                files_known: has_text || encrypted || files_known && !files.is_empty(),
                files,
                encrypted,
            });
        }
        let ids = self.home.add_to(account, letters).await;
        self.mails.extend(ids.into_iter().map(|id| id.0).zip(mails));
    }

    /// Something that changes what is found.
    pub(super) async fn happen(&mut self, dice: &mut StdRng) {
        let id = *self.mails.keys().choose(dice).unwrap();
        let store = self.home.store.clone();
        let row = store.message(MessageId(id)).await.unwrap();
        let mail = self.mails.get_mut(&id).unwrap();
        match dice.random_range(0..20) {
            0..4 => {
                let content = Content {
                    body: BodyText {
                        text: Some(mail.text.clone()),
                        ..BodyText::default()
                    },
                    preview: None,
                    parts: Some(
                        mail.files
                            .iter()
                            .enumerate()
                            .map(|(n, f)| part(n, f))
                            .collect(),
                    ),
                    headers: None,
                };
                if !mail.encrypted {
                    store.set_content(MessageId(id), content).await.unwrap();
                    (mail.seen, mail.text_known, mail.files_known) =
                        (mail.text.clone(), true, true);
                }
            }
            4 => {
                // Pruned. That is no reason not to find it any more.
                let prune = store.write(Lane::Normal, Commit::Alone, move |w| {
                    let is_here = w
                        .conn
                        .prepare("SELECT 1 FROM message WHERE id = ?1 AND body = 1")?
                        .exists([id])?;
                    if is_here { w.drop_content(id) } else { Ok(()) }
                });
                prune.await.unwrap();
            }
            5 if !mail.text_known => {
                store.set_unavailable(MessageId(id)).await.unwrap();
                if !mail.files_known {
                    mail.files.clear();
                }
                (mail.text_known, mail.files_known) = (true, true);
                mail.text = mail.seen.clone();
            }
            6 => {
                store
                    .write(Lane::Normal, Commit::Alone, move |w| w.purge(id))
                    .await
                    .unwrap();
                self.mails.remove(&id);
            }
            _ => {
                let label = if row.account_id == self.home.me {
                    "work"
                } else {
                    "projects"
                };
                let mailbox_id = self.home.mailbox(row.account_id, label).await;
                let action = match dice.random_range(0..14) {
                    0 => Action::Archive,
                    1 => Action::MoveToInbox,
                    2 => Action::Trash,
                    3 => Action::Junk,
                    4 => Action::MarkRead,
                    5 => Action::MarkUnread,
                    6 => Action::Star,
                    7 => Action::Unstar,
                    8 => Action::Important,
                    9 => Action::Mute,
                    10 => Action::Snooze { until: NOW + DAY },
                    11 => Action::SetCategory {
                        category: Category::Updates,
                        always: false,
                    },
                    12 => Action::Move { mailbox_id },
                    _ => Action::MarkRead,
                };
                let target =
                    if dice.random() && !matches!(action, Action::Mute | Action::Snooze { .. }) {
                        Target::Messages {
                            ids: vec![MessageId(id)],
                        }
                    } else {
                        Target::Threads {
                            ids: vec![row.thread_id],
                            view: None,
                        }
                    };
                // Some of it is not possible everywhere.
                let _ = store.act(target, action).await;
            }
        }
    }
}
