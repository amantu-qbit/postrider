use super::*;
use crate::testing::{TempDir, block_on, open};
use pr_types::ErrorKind;

fn remote(id: &str) -> RemoteCalendar {
    RemoteCalendar {
        remote_id: id.into(),
        name: id.to_uppercase(),
        color: None,
        writable: true,
        version: None,
        is_default: false,
        schedules: false,
    }
}
fn server() -> CalendarServer {
    CalendarServer::CalDav {
        url: "https://dav.example.org/".into(),
        username: "me".into(),
    }
}
fn new_source(account_id: Option<AccountId>) -> NewSource {
    NewSource {
        account_id,
        server: server(),
        name: "Home".into(),
        own_sign_in: true,
        entered_for: String::new(),
    }
}
fn time(first: i64, last: i64) -> EventTime {
    EventTime {
        first,
        last: Some(last),
        reminds: false,
    }
}
fn sent(remote_id: &str, version: &str, text: &str) -> ServerEvent {
    ServerEvent {
        remote_id: remote_id.into(),
        version: Some(version.into()),
        uid: remote_id.trim_end_matches(".ics").into(),
        text: text.into(),
        time: time(100, 200),
    }
}
fn wanted(id: Option<EventId>, calendar_id: CalendarId, uid: &str, text: &str) -> WantedEvent {
    WantedEvent {
        id,
        calendar_id,
        uid: uid.into(),
        text: text.into(),
        time: time(300, 400),
    }
}

struct Bench {
    s: Store,
    source: CalendarSourceId,
    cal: CalendarId,
    other: CalendarId,
    _dir: TempDir,
}

async fn bench() -> Bench {
    let dir = TempDir::new();
    let s = open(&dir).await;
    let both = vec![remote("a"), remote("b")];
    let source = s.add_calendar_source(new_source(None), both).await.unwrap();
    let all = s.calendars().await.unwrap();
    Bench {
        source,
        cal: all[0].id,
        other: all[1].id,
        s,
        _dir: dir,
    }
}

impl Bench {
    async fn hear(&self, e: ServerEvent) -> EventNews {
        self.s
            .apply_events(self.cal, vec![e], vec![], None, None)
            .await
            .unwrap()
    }
    async fn shown(&self) -> Vec<String> {
        let all = self.s.events_between(0, 1000, false, 100).await.unwrap();
        let mut all: Vec<_> = all.into_iter().map(|e| e.text).collect();
        all.sort();
        all
    }
    async fn only(&self, uid: &str) -> StoredEvent {
        self.s.events_with_uid(uid).await.unwrap().remove(0)
    }
}

#[test]
fn calendars_follow_the_server_and_keep_what_the_user_has_chosen() {
    block_on(async {
        let b = bench().await;
        let s = &b.s;
        assert!(
            !s.reconcile_calendars(b.source, vec![remote("a"), remote("b")])
                .await
                .unwrap()
        );
        s.update_calendar(
            b.other,
            Some("Mine".into()),
            Some("#112233".into()),
            Some(false),
            true,
        )
        .await
        .unwrap();
        let mut renamed = remote("b");
        renamed.name = "New".into();
        assert!(
            s.reconcile_calendars(b.source, vec![renamed.clone()])
                .await
                .unwrap()
        );
        let all = s.calendars().await.unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(
            (all[0].name.as_str(), all[0].visible, all[0].is_default),
            ("Mine", false, true)
        );
        s.update_calendar(b.other, Some(String::new()), None, None, false)
            .await
            .unwrap();
        assert_eq!(s.calendars().await.unwrap()[0].name, "New");
        renamed.writable = false;
        s.reconcile_calendars(b.source, vec![renamed])
            .await
            .unwrap();
        assert!(!s.calendars().await.unwrap()[0].is_default);
        let e = s
            .save_event(wanted(None, b.other, "x", "X"))
            .await
            .unwrap_err();
        assert_eq!(e.kind, ErrorKind::Permission);
    });
}

#[test]
fn what_the_server_says_is_shown_until_it_is_gone() {
    block_on(async {
        let b = bench().await;
        let many = (0..7)
            .map(|n| sent(&format!("{n}.ics"), "1", &format!("{n}")))
            .collect();
        let state = Some(("s1".to_owned(), Some("v1".to_owned())));
        let news =
            b.s.apply_events(b.cal, many, vec![], None, state)
                .await
                .unwrap();
        assert!(news.changed);
        assert_eq!(b.shown().await.len(), 7);
        let c = &b.s.calendars().await.unwrap()[0];
        assert_eq!(
            (c.state.as_deref(), c.version.as_deref()),
            (Some("s1"), Some("v1"))
        );
        assert!(
            !b.hear(sent("1.ics", "2", "1")).await.changed,
            "the same text is no news"
        );
        assert_eq!(
            b.s.known_events(b.cal).await.unwrap()["1.ics"].as_deref(),
            Some("2")
        );
        let all = Some(vec![
            "1.ics".to_owned(),
            "2.ics".to_owned(),
            "3.ics".to_owned(),
        ]);
        b.s.apply_events(b.cal, vec![], vec!["3.ics".into()], all, None)
            .await
            .unwrap();
        assert_eq!(b.shown().await, ["1", "2"]);
        assert!(b.s.events_between(200, 1000, false, 9).await.unwrap().len() == 2);
        assert!(
            b.s.events_between(201, 1000, false, 9)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(
            b.s.events_between(0, 100, false, 9)
                .await
                .unwrap()
                .is_empty()
        );
        b.s.update_calendar(b.cal, None, None, Some(false), false)
            .await
            .unwrap();
        assert!(b.shown().await.is_empty());
    });
}

#[test]
fn a_change_is_shown_at_once_and_sent_until_it_arrives() {
    block_on(async {
        let b = bench().await;
        b.hear(sent("1.ics", "1", "old")).await;
        let e = b.only("1").await;
        b.s.save_event(wanted(Some(e.id), b.cal, "1", "new"))
            .await
            .unwrap();
        assert_eq!(b.shown().await, ["new"]);
        let out = b.s.events_to_send(b.source).await.unwrap();
        assert_eq!(
            (out.len(), out[0].base.as_deref(), out[0].version.as_deref()),
            (1, Some("old"), Some("1"))
        );
        // It cannot be sent now, and is tried again later.
        b.s.event_delayed(e.id, &Error::network("off").into(), 60)
            .await
            .unwrap();
        assert!(b.s.events_to_send(b.source).await.unwrap().is_empty());
        assert!(b.s.has_events_to_send(b.source).await.unwrap());
        b.s.advance_clock(61);
        let out = b.s.events_to_send(b.source).await.unwrap();
        assert_eq!(out[0].attempts, 1);
        // While it is on its way the user changes it again.
        b.s.save_event(wanted(Some(e.id), b.cal, "1", "newer"))
            .await
            .unwrap();
        b.s.event_arrived(
            e.id,
            out[0].changed,
            "1.ics".into(),
            Some("2".into()),
            "new".into(),
        )
        .await
        .unwrap();
        let out = b.s.events_to_send(b.source).await.unwrap();
        assert_eq!(
            (out[0].base.as_deref(), out[0].version.as_deref()),
            (Some("new"), Some("2"))
        );
        b.s.event_arrived(
            e.id,
            out[0].changed,
            "1.ics".into(),
            Some("3".into()),
            "newer".into(),
        )
        .await
        .unwrap();
        assert!(!b.s.has_events_to_send(b.source).await.unwrap());
        assert_eq!(b.shown().await, ["newer"]);
    });
}

#[test]
fn news_does_not_overwrite_what_the_user_has_changed() {
    block_on(async {
        let b = bench().await;
        b.hear(sent("1.ics", "1", "old")).await;
        let id = b.only("1").await.id;
        b.s.save_event(wanted(Some(id), b.cal, "1", "mine"))
            .await
            .unwrap();
        b.hear(sent("1.ics", "2", "theirs")).await;
        assert_eq!(b.shown().await, ["mine"]);
        let e = b.s.event(id).await.unwrap();
        assert_eq!(
            (e.base.as_deref(), e.theirs.as_deref()),
            (Some("old"), Some("theirs"))
        );
        assert!(b.s.event_clashes(id, e.changed).await.unwrap());
        assert!(b.s.events_to_send(b.source).await.unwrap().is_empty());
        // Deleted there: still not lost here.
        b.s.apply_events(b.cal, vec![], vec!["1.ics".into()], None, None)
            .await
            .unwrap();
        assert_eq!(b.shown().await, ["mine"]);
        b.s.settle_event(id, true, None).await.unwrap();
        let out = b.s.events_to_send(b.source).await.unwrap();
        assert_eq!(
            (out[0].remote_id.as_deref(), out[0].theirs.as_deref()),
            (None, None)
        );
        assert_eq!(
            b.s.settle_event(id, true, None).await.unwrap_err().kind,
            ErrorKind::NotFound
        );
    });
}

#[test]
fn giving_up_brings_back_what_the_server_has() {
    block_on(async {
        let b = bench().await;
        b.hear(sent("1.ics", "1", "old")).await;
        let id = b.only("1").await.id;
        b.s.save_event(wanted(Some(id), b.cal, "1", "mine"))
            .await
            .unwrap();
        let changed = b.s.event(id).await.unwrap().changed;
        assert!(!b.s.event_refused(id, changed - 1, None).await.unwrap());
        assert!(
            b.s.event_refused(id, changed, Some(time(1, 2)))
                .await
                .unwrap()
        );
        assert_eq!(b.shown().await, ["old"]);
        let new =
            b.s.save_event(wanted(None, b.cal, "n", "new"))
                .await
                .unwrap();
        assert!(b.s.event_refused(new, 1, None).await.unwrap());
        assert_eq!(b.s.event(new).await.unwrap_err().kind, ErrorKind::NotFound);
    });
}

#[test]
fn one_that_was_changed_elsewhere_is_not_deleted_unseen() {
    block_on(async {
        let b = bench().await;
        b.hear(sent("1.ics", "1", "old")).await;
        let id = b.only("1").await.id;
        b.s.delete_event(id).await.unwrap();
        assert!(b.shown().await.is_empty());
        assert!(b.hear(sent("1.ics", "1", "old")).await.kept.is_empty());
        assert!(b.shown().await.is_empty());
        assert_eq!(b.hear(sent("1.ics", "2", "other")).await.kept, [id]);
        assert_eq!(b.shown().await, ["other"]);
        b.s.delete_event(id).await.unwrap();
        b.s.event_deleted(id).await.unwrap();
        // Undone after it is gone: it comes back under its number.
        assert_eq!(
            b.s.save_event(wanted(Some(id), b.cal, "1", "other"))
                .await
                .unwrap(),
            id
        );
        assert_eq!(b.shown().await, ["other"]);
    });
}

#[test]
fn what_was_deleted_can_come_back_at_any_moment() {
    block_on(async {
        let b = bench().await;
        b.hear(sent("1.ics", "v1", "ONE")).await;
        let id = b.only("1").await.id;
        // Taken back while the server deletes it: it has to be made anew.
        b.s.delete_event(id).await.unwrap();
        let again = wanted(Some(id), b.cal, "1", "ONE");
        b.s.save_event(again.clone()).await.unwrap();
        b.s.event_deleted(id).await.unwrap();
        let e = b.only("1").await;
        assert_eq!(
            (e.pending, e.remote_id, e.theirs),
            (Pending::Save, None, None)
        );
        // And taken back after that.
        b.s.delete_event(id).await.unwrap();
        b.s.event_deleted(id).await.unwrap();
        b.s.save_event(again).await.unwrap();
        let e = b.only("1").await;
        let name = "1.ics".to_owned();
        b.s.event_arrived(id, e.changed, name.clone(), Some("v2".into()), "ONE".into())
            .await
            .unwrap();
        // The server tells both that it was deleted and that it is there.
        let there = vec![sent("1.ics", "v2", "ONE")];
        b.s.apply_events(b.cal, there, vec![name], None, None)
            .await
            .unwrap();
        assert_eq!(b.shown().await, ["ONE"]);
    });
}

#[test]
fn an_answer_that_got_lost_does_not_make_two() {
    block_on(async {
        let b = bench().await;
        let id =
            b.s.save_event(wanted(None, b.cal, "1", "mine"))
                .await
                .unwrap();
        // Sent, and nothing was heard. Then the server tells of it.
        b.hear(sent("1.ics", "1", "mine")).await;
        assert_eq!(b.shown().await, ["mine"]);
        let e = b.s.event(id).await.unwrap();
        assert_eq!(
            (e.remote_id.as_deref(), e.pending),
            (Some("1.ics"), Pending::Save)
        );
        // The same when the news were quicker than the answer.
        let two =
            b.s.save_event(wanted(None, b.cal, "2", "two"))
                .await
                .unwrap();
        let mut news = sent("2.ics", "1", "two");
        news.uid = "changed by the server".into();
        b.hear(news).await;
        b.s.event_arrived(two, 1, "2.ics".into(), Some("1".into()), "two".into())
            .await
            .unwrap();
        assert_eq!(b.shown().await, ["mine", "two"]);
    });
}

#[test]
fn an_event_that_moves_is_deleted_only_when_it_has_arrived() {
    block_on(async {
        let b = bench().await;
        b.hear(sent("1.ics", "1", "old")).await;
        let id = b.only("1").await.id;
        let new =
            b.s.move_event(id, wanted(None, b.other, "1", "old"))
                .await
                .unwrap();
        assert_eq!(b.shown().await, ["old"]);
        let out = b.s.events_to_send(b.source).await.unwrap();
        assert_eq!(out.iter().map(|e| e.id).collect::<Vec<_>>(), [new]);
        b.s.event_arrived(new, out[0].changed, "x.ics".into(), None, "old".into())
            .await
            .unwrap();
        let out = b.s.events_to_send(b.source).await.unwrap();
        assert_eq!((out[0].id, out[0].pending), (id, Pending::Delete));
    });
}

#[test]
fn nothing_remains_of_a_source_that_was_removed() {
    block_on(async {
        let b = bench().await;
        b.hear(sent("1.ics", "1", "old")).await;
        b.s.remove_calendar_source(b.source).await.unwrap();
        assert!(b.s.calendars().await.unwrap().is_empty());
        assert!(b.s.events_with_uid("1").await.unwrap().is_empty());
        // An answer that comes late changes nothing.
        assert!(!b.hear(sent("1.ics", "1", "old")).await.changed);
        assert!(b.s.events_with_uid("1").await.unwrap().is_empty());
    });
}

#[test]
fn an_event_that_could_not_move_stays_where_it_was() {
    block_on(async {
        for refused in [true, false] {
            let b = bench().await;
            b.hear(sent("1.ics", "1", "old")).await;
            let id = b.only("1").await.id;
            let new =
                b.s.move_event(id, wanted(None, b.other, "2", "moved"))
                    .await
                    .unwrap();
            if refused {
                let changed = b.s.event(new).await.unwrap().changed;
                assert!(b.s.event_refused(new, changed, None).await.unwrap());
            } else {
                // The other calendar is gone before the event has arrived there.
                let left = vec![remote("a")];
                b.s.reconcile_calendars(b.source, left).await.unwrap();
            }
            assert!(b.s.events_to_send(b.source).await.unwrap().is_empty());
            assert_eq!(b.shown().await, ["old"]);
        }
    });
}
