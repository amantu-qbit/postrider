//! A server that does not let us in any more.

use super::trouble::minutes;
use super::{BOTH, letter, quick, run, with_letters};
use crate::testing::Bench;
use crate::testing::server::{Call, Fault, Style};
use pr_types::*;
use std::time::{Duration, Instant};

/// A minute and a half of the engine's time. At the latest after two the server would be asked anyway.
const AT_ONCE: Duration = Duration::from_millis(450);

/// Until the user is told that nobody is let in, and why.
async fn is_told(b: &Bench, kind: ErrorKind) -> Duration {
    let start = Instant::now();
    b.until("the user is told", async || {
        b.account().status().error.is_some_and(|e| e.kind == kind)
    })
    .await;
    start.elapsed()
}

async fn works_again(b: &mut Bench) {
    b.server.lock_out(None);
    b.account().sync_now();
    b.settled().await;
    b.until("it listens", async || b.account().is_listening())
        .await;
    assert_eq!(b.account().status().error, None);
}

/// The worker's connection goes on after that as if nothing had happened, often for days.
#[test]
fn whoever_is_not_let_in_any_more_hears_of_it_although_the_connection_still_works() {
    use ErrorKind::{Auth, Network, Permission};
    run(async {
        for style in BOTH {
            // Another password, or the account is blocked. Either the server says why it ends the connection of those
            // who listen, or their next attempt tells.
            for (end, refusal) in [(Auth, Auth), (Network, Auth), (Permission, Permission)] {
                let mut b = with_letters(style, 1).await;
                works_again(&mut b).await;
                quick(AT_ONCE, async || {
                    b.server.lock_out(Some(refusal));
                    let signed_in = b.server.sign_ins();
                    b.server.hang_up(end);
                    let took = is_told(&b, refusal).await;
                    assert!(
                        b.server.sign_ins() <= signed_in + 2,
                        "nobody wants the account to be blocked"
                    );
                    works_again(&mut b).await;
                    took
                })
                .await;
            }
        }
    });
}

#[test]
fn a_request_that_is_refused_is_a_reason_to_find_out_about_the_password() {
    run(async {
        let mut b = with_letters(Style::Folders, 1).await;
        works_again(&mut b).await;
        // It was only about this request.
        b.account().heard(Some(&Error::auth("No.")));
        minutes(1).await;
        assert_eq!(b.account().status().error, None);
        quick(AT_ONCE, async || {
            b.server.lock_out(Some(ErrorKind::Auth));
            b.account().heard(Some(&Error::auth("No.")));
            let took = is_told(&b, ErrorKind::Auth).await;
            works_again(&mut b).await;
            took
        })
        .await;
    });
}

/// Some allow a single connection, and call the password wrong if there is a second one.
#[test]
fn a_server_that_refuses_only_those_who_listen_is_asked_instead() {
    run(async {
        let mut b = with_letters(Style::Folders, 1).await;
        works_again(&mut b).await;
        (0..1000).for_each(|_| b.server.fault(Call::Watch, Fault::Before(ErrorKind::Auth)));
        let signed_in = b.server.sign_ins();
        b.server.hang_up(ErrorKind::Auth);
        for n in 2..6 {
            b.server.deliver("INBOX", letter(n));
            b.until("new mail arrives", async || b.inbox().await.len() == n)
                .await;
            assert_eq!(b.account().status().error, None);
            minutes(10).await;
        }
        let times = b.server.sign_ins() - signed_in;
        println!("signed in {times} times");
        assert!(times <= 12, "signed in {times} times");
    });
}
