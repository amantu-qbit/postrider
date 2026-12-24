//! The program as a whole: what is locked when, and what happens to data that cannot be opened.

use super::*;
use crate::events::Events;
use crate::host::fake::FakeHost;
use crate::testing::server::{Call, FakeServer, Fault, Style};
use crate::testing::{Bench, Switchboard, add_account, folder, in_time, options};
use async_trait::async_trait;
use std::task::Poll;
use std::time::SystemTime;
use zeroize::Zeroizing;

const PHRASE: &str = "four random words";
const MINUTE: Duration = Duration::from_secs(60);

fn run(f: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
        .block_on(f);
}

/// Its keychain can be told to take its time.
#[derive(Default)]
struct SlowHost {
    keychain: FakeHost,
    is_slow: Mutex<bool>,
    /// Somebody waits for it.
    asked: Notify,
    answer: Notify,
}

#[async_trait]
impl Host for SlowHost {
    async fn read_key(&self) -> Result<Option<Zeroizing<Vec<u8>>>> {
        self.keychain.read_key().await
    }
    async fn write_key(&self, key: &[u8]) -> Result<()> {
        self.keychain.write_key(key).await
    }
    async fn delete_key(&self) -> Result<()> {
        if *self.is_slow.lock().unwrap() {
            self.asked.notify_one();
            self.answer.notified().await;
        }
        self.keychain.delete_key().await
    }
    async fn open_url(&self, _: &str) -> Result<()> {
        Ok(())
    }
    async fn open_file(&self, _: &Path) -> Result<()> {
        Ok(())
    }
}

/// The program with an empty store, which is locked after five minutes.
struct Program {
    dir: tempfile::TempDir,
    host: Arc<SlowHost>,
    switchboard: Arc<Switchboard>,
    inner: Arc<Inner>,
    events: Events,
}

impl Program {
    async fn new() -> Self {
        // The first database of a process has to be opened by itself, and a bench sees to that.
        drop(Bench::idle(FakeServer::new(Style::Folders)).await);
        let (dir, host) = (folder(), Arc::new(SlowHost::default()));
        let switchboard = Arc::new(Switchboard::default());
        let inner = start(dir.path(), &host, &switchboard).await;
        let p = Self {
            events: inner.bus.subscribe(),
            dir,
            host,
            switchboard,
            inner,
        };
        let new = SetPassphraseReq {
            current: None,
            new: Some(PHRASE.into()),
        };
        p.inner.set_passphrase(new).await.unwrap();
        p.lock_after(5);
        p
    }
    fn lock_after(&self, minutes: u32) {
        let s = self.inner.session().unwrap();
        s.set_settings(Settings {
            auto_lock_minutes: minutes,
            ..(*s.settings()).clone()
        });
    }
    /// The computer sleeps, and only one of the clocks goes on.
    fn sleep(&self, d: Duration) {
        self.inner.active_at.lock().unwrap().1 -= d;
    }
    async fn locked(&mut self) {
        let locked = async { while !matches!(self.events.next().await, Some(AppEvent::Locked)) {} };
        in_time("somebody locks it", locked).await;
        assert_eq!(self.inner.session().err().unwrap().kind, ErrorKind::Locked);
    }
    /// The minder has had the time to look.
    async fn still_open(&self) {
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(self.inner.state(), StoreState::Open);
    }
    fn database(&self) -> std::path::PathBuf {
        let files = std::fs::read_dir(self.dir.path().join("data").join(STORE_DIR)).unwrap();
        files
            .map(|f| f.unwrap().path())
            .find(|f| f.extension().is_some_and(|e| e == "db"))
            .unwrap()
    }
    async fn unlock(&self) -> Bootstrap {
        self.inner
            .unlock(UnlockReq {
                passphrase: PHRASE.into(),
            })
            .await
            .unwrap()
    }
    async fn restart(&mut self) {
        self.inner.stop().await;
        self.inner = start(self.dir.path(), &self.host, &self.switchboard).await;
        self.events = self.inner.bus.subscribe();
    }
}

async fn start(dir: &Path, host: &Arc<SlowHost>, switchboard: &Arc<Switchboard>) -> Arc<Inner> {
    start_with(dir, host, switchboard, 200).await
}
/// All waiting times are so many times shorter than in earnest.
async fn start_with(
    dir: &Path,
    host: &Arc<SlowHost>,
    switchboard: &Arc<Switchboard>,
    hurry: u32,
) -> Arc<Inner> {
    let inner = Inner::start(options(dir), host.clone(), switchboard.clone(), hurry)
        .await
        .unwrap();
    // A program that another test starts at this moment can still share the lock of the data for an instant.
    for _ in 0..100 {
        match inner.bootstrap().await {
            Err(e) if e.kind == ErrorKind::Conflict => {
                tokio::time::sleep(Duration::from_millis(20)).await
            }
            seen => {
                seen.unwrap();
                return inner;
            }
        }
    }
    panic!("somebody else uses the data");
}

#[test]
fn the_time_with_the_lid_closed_counts() {
    run(async {
        let mut p = Program::new().await;
        p.sleep(4 * MINUTE);
        p.inner.wake();
        p.still_open().await;
        // Nobody has touched it since, so together it is more than five minutes.
        p.sleep(2 * MINUTE);
        p.inner.wake();
        p.locked().await;
        assert_eq!(p.unlock().await.store, StoreState::Open);
        p.still_open().await;
    });
}

/// The minder looks every ten seconds. Whoever is faster does not get in either.
#[test]
fn the_first_key_after_a_night_does_not_put_off_locking() {
    run(async {
        let mut p = Program::new().await;
        p.sleep(8 * 60 * MINUTE);
        p.inner.active();
        p.locked().await;

        // On the lock page keys are not a reason to do anything, and the passphrase opens it for good.
        p.inner.active();
        p.unlock().await;
        p.inner.wake();
        p.still_open().await;
    });
}

#[test]
fn keys_put_off_locking_and_a_clock_that_is_set_back_does_no_harm() {
    run(async {
        let p = Program::new().await;
        for _ in 0..3 {
            p.sleep(3 * MINUTE);
            p.inner.active();
        }
        p.inner.active_at.lock().unwrap().1 += 60 * MINUTE;
        p.inner.wake();
        p.still_open().await;
        // Without a passphrase, or if it is not wanted, it stays open.
        p.lock_after(0);
        p.sleep(24 * 60 * MINUTE);
        p.inner.wake();
        p.still_open().await;
    });
}

/// Snoozed conversations and scheduled letters go by the clock on the wall.
#[test]
fn whoever_waits_for_a_time_of_day_hears_that_the_clock_was_set() {
    run(async {
        let p = Program::new().await;
        let session = p.inner.session().unwrap();
        type Set = fn(&mut SystemTime);
        let ways: [Set; 2] = [
            |t| *t -= Duration::from_secs(5),
            |t| *t += Duration::from_secs(5),
        ];
        for set in ways {
            let moved = session.clock_moved.notified();
            set(&mut p.inner.clocks.lock().unwrap().agreed.1);
            p.inner.look.notify_one();
            in_time("it looks again what is due", moved).await;
        }
        // Without a reason nobody is woken.
        let moved = session.clock_moved.notified();
        p.inner.look.notify_one();
        assert!(
            tokio::time::timeout(Duration::from_millis(100), moved)
                .await
                .is_err()
        );
    });
}

/// By a wrong clock a good certificate is too old, or not valid yet.
#[test]
fn whoever_puts_the_clock_right_does_not_wait_for_the_next_attempt() {
    run(async {
        let mut p = Program::new().await;
        p.inner.stop().await;
        // In earnest that is after 20 seconds.
        p.inner = start_with(p.dir.path(), &p.host, &p.switchboard, 1).await;
        p.unlock().await;
        let session = p.inner.session().unwrap();
        let server = FakeServer::new(Style::Folders);
        server.fault(Call::List, Fault::Before(ErrorKind::Certificate));
        let id = add_account(&session, &p.switchboard, "me@example.com", &server).await;
        let account = session.account(id).unwrap();
        let until = async |is_refused: bool| {
            while account
                .status()
                .error
                .is_some_and(|e| e.kind == ErrorKind::Certificate)
                != is_refused
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        in_time("the server is not trusted", until(true)).await;
        p.inner.clocks.lock().unwrap().agreed.1 -= 60 * MINUTE;
        p.inner.look.notify_one();
        let again = tokio::time::timeout(Duration::from_secs(15), until(false));
        assert!(again.await.is_ok(), "it is not asked again");
    });
}

/// The settings decide, for example, whether it goes on in the background when the window is closed.
#[test]
fn the_program_around_it_does_not_learn_the_password_of_the_proxy() {
    run(async {
        let p = Program::new().await;
        let session = p.inner.session().unwrap();
        let proxy = ProxySettings {
            kind: ProxyKind::Http,
            host: "proxy.example".into(),
            port: 3128,
            username: Some("me".into()),
            password: Some("secret".into()),
        };
        session.set_settings(Settings {
            proxy: Some(proxy.clone()),
            ..(*session.settings()).clone()
        });
        assert_eq!(
            p.inner.settings().proxy,
            Some(ProxySettings {
                password: None,
                ..proxy
            })
        );
    });
}

/// It works before the window is there, and something may be due.
#[test]
fn what_was_said_since_the_start_is_not_lost() {
    run(async {
        let mut p = Program::new().await;
        p.inner.stop().await;
        p.inner = start(p.dir.path(), &p.host, &p.switchboard).await;
        assert_eq!(p.unlock().await.store, StoreState::Open);
        let mut events = p.inner.bus.subscribe();
        let unlocked = async { while !matches!(events.next().await, Some(AppEvent::Unlocked)) {} };
        in_time("it says that it was unlocked", unlocked).await;
    });
}

/// Then servers that say nothing are asked more often.
#[test]
fn the_accounts_hear_that_somebody_is_there() {
    run(async {
        let p = Program::new().await;
        let session = p.inner.session().unwrap();
        let server = FakeServer::new(Style::Folders);
        let id = add_account(&session, &p.switchboard, "me@example.com", &server).await;
        let account = session.account(id).unwrap();
        assert!(!account.is_attended());
        p.inner.active();
        assert!(account.is_attended());
        // Five minutes later.
        tokio::time::sleep(Duration::from_millis(1600)).await;
        assert!(!account.is_attended());
        p.inner.active();
        assert!(account.is_attended());
    });
}

#[test]
fn nothing_locks_it_while_it_is_being_unlocked() {
    run(async {
        let mut p = Program::new().await;
        p.inner.lock().await.unwrap();
        p.locked().await;
        p.sleep(60 * MINUTE);
        *p.host.is_slow.lock().unwrap() = true;
        let inner = p.inner.clone();
        let unlocking = tokio::spawn(async move {
            inner
                .unlock(UnlockReq {
                    passphrase: PHRASE.into(),
                })
                .await
                .unwrap()
        });
        // It is open already, but the keychain takes a while.
        p.host.asked.notified().await;
        let inner = p.inner.clone();
        let looking = tokio::spawn(async move { inner.lock_if_left().await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        p.host.answer.notify_one();
        assert_eq!(unlocking.await.unwrap().store, StoreState::Open);
        looking.await.unwrap();
        p.still_open().await;
    });
}

#[test]
fn whoever_has_just_unlocked_it_is_not_locked_out_by_an_earlier_look() {
    run(async {
        let p = Program::new().await;
        p.sleep(60 * MINUTE);
        // The minder has seen that nobody is there, and waits for its turn.
        let changing = p.inner.changing.lock().await;
        let inner = p.inner.clone();
        let looking = tokio::spawn(async move { inner.lock_if_left().await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        p.inner.somebody_is_here();
        drop(changing);
        looking.await.unwrap();
        assert_eq!(p.inner.state(), StoreState::Open);
    });
}

#[test]
fn trying_again_after_damage_leads_back_to_the_passphrase() {
    run(async {
        let mut p = Program::new().await;
        p.inner.stop().await;
        let file = p.database();
        let good = std::fs::read(&file).unwrap();
        // The beginning, which looks like a wrong key, and something in the middle.
        for damage in [0..64, 5000..good.len()] {
            let mut bad = good.clone();
            bad[damage.clone()].fill(0x55);
            std::fs::write(&file, &bad).unwrap();
            p.restart().await;
            assert_eq!(p.inner.state(), StoreState::Locked);
            let seen = p.unlock().await.store;
            assert!(
                matches!(seen, StoreState::Damaged | StoreState::KeyMissing),
                "{damage:?}: {seen:?}"
            );
            // The user brings back a copy, or whatever was wrong is over.
            std::fs::write(&file, &good).unwrap();
            assert_eq!(
                p.inner.bootstrap().await.unwrap().store,
                StoreState::Locked,
                "try again"
            );
            assert_eq!(p.unlock().await.store, StoreState::Open);
            p.inner.stop().await;
        }
    });
}

/// Whoever is told that the data is damaged starts over, and that deletes it.
#[test]
fn a_disk_that_does_not_cooperate_is_no_damage() {
    run(async {
        let mut p = Program::new().await;
        p.inner.stop().await;
        let (file, aside) = (p.database(), p.dir.path().join("aside"));
        std::fs::rename(&file, &aside).unwrap();
        // Nobody can read this, not even an administrator, who may read everything.
        std::fs::create_dir(&file).unwrap();
        p.restart().await;
        for _ in 0..2 {
            let e = p
                .inner
                .unlock(UnlockReq {
                    passphrase: PHRASE.into(),
                })
                .await
                .unwrap_err();
            assert_eq!(e.kind, ErrorKind::Storage, "{e}");
            assert_eq!(p.inner.bootstrap().await.unwrap().store, StoreState::Locked);
        }
        std::fs::remove_dir(&file).unwrap();
        std::fs::rename(&aside, &file).unwrap();
        assert_eq!(p.unlock().await.store, StoreState::Open);
    });
}

/// Goes on with a request so many times, and then nobody waits for it any more. Returns whether it was finished.
async fn given_up<T>(after: usize, request: impl Future<Output = T>) -> bool {
    let mut request = std::pin::pin!(request);
    let mut left = after;
    std::future::poll_fn(|cx| {
        if left == 0 {
            return Poll::Ready(false);
        }
        left -= 1;
        request.as_mut().poll(cx).map(|_| true)
    })
    .await
}

/// A window can be closed at any moment, and half a session would keep the next one from opening the data.
#[test]
fn whoever_does_not_wait_until_it_is_open_or_closed_does_no_harm() {
    run(async {
        let p = Program::new().await;
        let session = p.inner.session().unwrap();
        // The first one works already while the others are being prepared.
        let accounts = ["me@example.com", "me@example.org", "me@example.net"];
        for email in accounts {
            add_account(
                &session,
                &p.switchboard,
                email,
                &FakeServer::new(Style::Folders),
            )
            .await;
        }
        let disconnect = Settings {
            while_locked: WhileLocked::Disconnect,
            ..(*session.settings()).clone()
        };
        p.inner.set_settings(disconnect).await.unwrap();
        drop(session);
        for after in 1.. {
            p.inner.lock().await.unwrap();
            assert!(p.inner.open_session().is_none());
            let done = given_up(
                after,
                p.inner.unlock(UnlockReq {
                    passphrase: PHRASE.into(),
                }),
            )
            .await;
            assert_eq!(
                p.unlock().await.store,
                StoreState::Open,
                "opening, given up after {after}"
            );
            assert_eq!(p.inner.session().unwrap().accounts().len(), accounts.len());
            if done {
                break;
            }
        }
        for after in 1.. {
            let done = given_up(after, p.inner.lock()).await;
            assert_eq!(
                p.unlock().await.store,
                StoreState::Open,
                "closing, given up after {after}"
            );
            if done {
                break;
            }
        }
    });
}

/// The user has said that everything is to be deleted.
#[test]
fn starting_over_goes_on_to_the_end_without_anybody_waiting() {
    run(async {
        let p = Program::new().await;
        for after in 1.. {
            let done = given_up(after, p.inner.reset()).await;
            let seen = p.inner.bootstrap().await.unwrap();
            assert_eq!(
                (seen.store, seen.passphrase_set),
                (StoreState::Open, false),
                "given up after {after}"
            );
            // Opening it without a passphrase can be given up as well.
            p.inner.stop().await;
            given_up(after, p.inner.bootstrap()).await;
            assert_eq!(p.inner.bootstrap().await.unwrap().store, StoreState::Open);
            if done {
                break;
            }
            let new = SetPassphraseReq {
                current: None,
                new: Some(PHRASE.into()),
            };
            p.inner.set_passphrase(new).await.unwrap();
        }
    });
}
