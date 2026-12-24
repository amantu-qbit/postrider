//! Giving up, closing the window and crashes, at random moments.

use super::*;

/// A different one each time, but the same for the same `n`.
fn at_random(n: u64, below: u64) -> u64 {
    // SplitMix64
    let mut z = n
        .wrapping_add(0x9e37_79b9_7f4a_7c15)
        .wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    (z ^ (z >> 31)) % below
}

/// Random moments to interrupt something at. They find out by themselves how long it takes on this computer
/// at this hour, so that about every second one is too late.
struct Moments {
    n: u64,
    micros: f64,
    early: u32,
    late: u32,
}

impl Moments {
    fn new() -> Self {
        Self {
            n: 0,
            micros: 5000.0,
            early: 0,
            late: 0,
        }
    }
    fn next(&mut self) -> Duration {
        self.n += 1;
        Duration::from_micros(at_random(self.n, self.micros as u64 + 1))
    }
    /// It was finished before the last moment.
    fn was_late(&mut self) {
        self.late += 1;
        self.micros *= 0.85;
    }
    fn was_early(&mut self) {
        self.early += 1;
        self.micros *= 1.2;
    }
}

impl Drop for Moments {
    fn drop(&mut self) {
        println!(
            "{} early, {} late, now within {:.1} ms",
            self.early,
            self.late,
            self.micros / 1000.0
        );
        assert!(
            // Elsewhere a sleep takes longer than all of the work.
            std::thread::panicking()
                || self.early > 1 && self.late > 1
                || !cfg!(target_os = "linux"),
            "this has not tried much"
        );
    }
}

/// Goes on this long after the check of the last server. All of the work after it can be done in less than a
/// millisecond, and no timer is that exact.
async fn after_the_check(d: &Desk, last: &str, moment: Duration) {
    let start = Instant::now();
    while d.internet.seen(last).is_empty() {
        assert!(start.elapsed() < LIMIT, "the check is not over");
        tokio::task::yield_now().await;
    }
    let over = Instant::now();
    while over.elapsed() < moment {
        tokio::task::yield_now().await;
    }
}

#[tokio::test]
async fn giving_up_at_any_moment_leaves_either_an_account_that_works_or_nothing() {
    let d = Desk::new().await;
    let mut moments = Moments::new();
    for n in 0..60 {
        for host in ["imap.example.org", "smtp.example.org"] {
            d.internet.change(host, |m| {
                m.delay = Duration::from_micros(at_random(1000 + n, 3000))
            });
        }
        let moment = moments.next();
        let giving_up = async {
            tokio::time::sleep(moment).await;
            cancel(&d.session).await.unwrap();
        };
        let (result, ()) = tokio::join!(
            add(&d.session, request("anna@example.org", "right")),
            giving_up
        );
        match result {
            Ok(account) => {
                moments.was_late();
                assert_eq!(d.accounts().await, std::slice::from_ref(&account));
                d.until_idle(account.id).await;
                remove(
                    &d.session,
                    AccountRef {
                        account_id: account.id,
                    },
                )
                .await
                .unwrap();
            }
            Err(e) => {
                moments.was_early();
                assert_eq!(e.kind, ErrorKind::Cancelled, "{e:?}");
            }
        }
        d.assert_untouched().await;
    }
}

/// The window is closed, or the interface asks no more, in the middle of it.
#[tokio::test]
async fn a_request_that_is_dropped_leaves_either_an_account_that_works_or_nothing() {
    let d = Desk::new().await;
    let mut moments = Moments::new();
    for _ in 0..60 {
        let _ = tokio::time::timeout(
            moments.next(),
            add(&d.session, request("anna@example.org", "right")),
        )
        .await;
        // If it has got to the point where it is stored, that goes on without anybody waiting.
        drop(d.session.change_accounts().await);
        tokio::time::sleep(Duration::from_millis(1)).await;
        drop(d.session.change_accounts().await);
        if let [account] = &d.accounts().await[..] {
            moments.was_late();
            d.until_idle(account.id).await;
            remove(
                &d.session,
                AccountRef {
                    account_id: account.id,
                },
            )
            .await
            .unwrap();
        } else {
            moments.was_early();
        }
        d.assert_untouched().await;
    }
}

/// The store stops writing at a random point, as if the computer had failed there.
#[tokio::test]
async fn a_crash_at_any_moment_leaves_either_an_account_that_works_or_nothing() {
    let mut d = Desk::new().await;
    let mut moments = Moments::new();
    for _ in 0..60 {
        let s = d.session.clone();
        let adding = tokio::spawn(async move {
            let mut req = request("anna@example.org", "right");
            req.smtp_password = Some("right".into());
            add(&s, req).await
        });
        after_the_check(&d, "smtp.example.org:465", moments.next()).await;
        d.session.store.close().await.unwrap();
        let answer = adding.await.unwrap();
        let _ = d.session.end().await;

        d.internet.forget_seen();
        d.reopen().await;
        match &d.accounts().await[..] {
            [account] => {
                moments.was_late();
                assert_eq!(
                    d.secret(account.id, "password").await.as_deref(),
                    Some("right")
                );
                assert_eq!(
                    d.secret(account.id, "smtp_password").await.as_deref(),
                    Some("right")
                );
                d.until_idle(account.id).await;
                remove(
                    &d.session,
                    AccountRef {
                        account_id: account.id,
                    },
                )
                .await
                .unwrap();
            }
            [] => {
                moments.was_early();
                assert!(answer.is_err(), "the user was told that it is there");
            }
            more => panic!("{more:?}"),
        }
        d.assert_untouched().await;
        d.internet.forget_seen();
    }
}

#[tokio::test]
async fn giving_up_a_change_at_any_moment_leaves_an_account_that_works() {
    let (d, account) = desk_with_account().await;
    let mut moments = Moments::new();
    let mail_here = d.internet.world_mail("smtp.example.org");
    d.internet.add("smtp.example.org", 587, "right", &mail_here);
    for host in ["imap.example.org", "smtp.example.org"] {
        d.internet
            .change(host, |m| m.delay = Duration::from_millis(1));
    }
    for n in 0..40 {
        let port = if n % 2 == 0 { 587 } else { 465 };
        let config = with_smtp_at(
            &account.config,
            server("smtp.example.org", port, "anna@example.org"),
        );
        let before = d.accounts().await.remove(0).config;
        let moment = moments.next();
        let giving_up = async {
            tokio::time::sleep(moment).await;
            cancel(&d.session).await.unwrap();
        };
        let req = UpdateAccountReq {
            config: Some(config.clone()),
            password: Some("right".into()),
            ..change(account.id)
        };
        let (result, ()) = tokio::join!(update(&d.session, req), giving_up);
        let now = d.accounts().await.remove(0).config;
        match result {
            Ok(_) => {
                moments.was_late();
                assert_eq!(now, config);
            }
            Err(e) => {
                moments.was_early();
                assert_eq!((e.kind, now), (ErrorKind::Cancelled, before));
            }
        }
        d.until_idle(account.id).await;
    }
    // Two connections of the account, and nothing else.
    d.until("the others are closed", async || {
        d.internet.world().open <= 2
    })
    .await;
}

/// The store stops writing at a random point, as if the computer had failed there.
#[tokio::test]
async fn a_crash_during_a_change_never_pairs_a_password_with_the_wrong_server() {
    let (mut d, account) = desk_with_account().await;
    let id = account.id;
    let elsewhere = FakeServer::new(Style::Folders);
    d.internet.add("imap.new.example", 993, "new", &elsewhere);
    d.internet.add("smtp.new.example", 465, "new", &elsewhere);
    let mut new = at_example_org("anna@example.org");
    new.incoming = Incoming::Imap {
        server: server("imap.new.example", 993, "anna@example.org"),
    };
    new.outgoing = Outgoing::Smtp {
        server: server("smtp.new.example", 465, "anna@example.org"),
    };
    let mut seen = std::collections::BTreeMap::new();
    let mut moments = Moments::new();
    for _ in 0..60 {
        let s = d.session.clone();
        let req = UpdateAccountReq {
            config: Some(new.clone()),
            password: Some("new".into()),
            ..change(id)
        };
        let changing = tokio::spawn(async move { update(&s, req).await });
        after_the_check(&d, "smtp.new.example:465", moments.next()).await;
        d.session.store.close().await.unwrap();
        let _ = changing.await.unwrap();
        let _ = d.session.end().await;
        d.reopen().await;

        let is_new = d.accounts().await[0].config == new;
        let password = d.secret(id, "password").await;
        match (is_new, password.as_deref()) {
            (false, Some("right") | None) | (true, Some("new") | None) => {}
            other => panic!("{other:?}"),
        }
        if is_new && password.is_some() {
            moments.was_late()
        } else {
            moments.was_early()
        }
        *seen.entry((is_new, password)).or_insert(0) += 1;
        // Back to the beginning.
        let back = UpdateAccountReq {
            config: Some(account.config.clone()),
            password: Some("right".into()),
            ..change(id)
        };
        update(&d.session, back).await.unwrap();
        d.until_idle(id).await;
        d.internet.forget_seen();
    }
    println!("{seen:?}");
}
