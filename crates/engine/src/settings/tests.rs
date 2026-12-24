use super::*;
use crate::accounts::testing::is_punctuated;
use crate::app::Inner;
use crate::host::fake::FakeHost;
use crate::testing::server::{Call, FakeServer, Style, mail};
use crate::testing::{Bench, Switchboard, options};
use pr_types::api::{ProxyKind, SetPassphraseReq, Theme};
use pr_types::{AccountId, ErrorKind, TlsMode};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn run(f: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
        .block_on(f);
}

async fn bench() -> Bench {
    let server = FakeServer::new(Style::Folders);
    server.deliver("INBOX", mail("Ann <ann@example.org>", "Lunch", "At noon?"));
    Bench::new(server).await
}

/// The settings as the interface has them, with a change.
fn changed(s: &Session, f: impl FnOnce(&mut Settings)) -> Settings {
    let mut new = shown(&s.settings());
    f(&mut new);
    new
}
async fn change(s: &Arc<Session>, f: impl FnOnce(&mut Settings)) -> Result<Settings> {
    set(s, changed(s, f), false).await
}

fn proxy(host: &str, port: u16, login: Option<(&str, Option<&str>)>) -> Option<ProxySettings> {
    Some(ProxySettings {
        kind: ProxyKind::Http,
        host: host.into(),
        port,
        username: login.map(|l| l.0.into()),
        password: login.and_then(|l| l.1).map(Secret::from),
    })
}

/// The password that would be sent now.
fn password(s: &Session) -> Option<String> {
    s.settings()
        .proxy
        .as_ref()?
        .password
        .as_ref()
        .map(|p| p.expose().to_owned())
}
/// The one in the vault.
async fn stored_password(s: &Session) -> Option<String> {
    s.store
        .secret(None, PROXY_PASSWORD)
        .await
        .unwrap()
        .map(|p| p.expose_secret().to_owned())
}

// ── Checking ──

#[test]
fn what_makes_no_sense_is_refused_and_changes_nothing() {
    run(async {
        let mut b = bench().await;
        let s = b.session.clone();
        let before = s.settings();
        let client = |id: &str| OAuthClient {
            provider: OAuthProvider::Google,
            client_id: id.into(),
            client_secret: None,
        };
        let long = "x".repeat(MAX_TEXT + 1);
        let issuer = OAuthProvider::Custom {
            issuer: long.clone(),
        };
        type Change<'a> = Box<dyn FnOnce(&mut Settings) + 'a>;
        let wrong: Vec<(&str, Change)> = vec![
            ("Sending can be undone", Box::new(|s| s.undo_send_secs = 7)),
            (
                "Sending can be undone",
                Box::new(|s| s.undo_send_secs = u32::MAX),
            ),
            ("Quiet hours", Box::new(|s| s.quiet_from = 1440)),
            (
                "Quiet hours",
                Box::new(|s| (s.quiet_from, s.quiet_until) = (60, u32::MAX)),
            ),
            (
                "Set a passphrase first",
                Box::new(|s| s.auto_lock_minutes = 1),
            ),
            (
                "no longer exists",
                Box::new(|s| s.default_account = Some(AccountId(4711))),
            ),
            (
                "Enter the name",
                Box::new(|s| s.proxy = proxy(" ", 8080, None)),
            ),
            (
                "Enter the port",
                Box::new(|s| s.proxy = proxy("proxy.example.com", 0, None)),
            ),
            (
                "Enter the password",
                Box::new(|s| s.proxy = proxy("proxy.example.com", 8080, Some(("ann", None)))),
            ),
            (
                "host",
                Box::new(|s| s.proxy = proxy("http://proxy.example.com/", 8080, None)),
            ),
            (
                "cannot be sent",
                Box::new(|s| s.proxy = proxy("proxy.example.com", 8080, Some(("a:b", Some("x"))))),
            ),
            (
                "too long",
                Box::new(|s| s.proxy = proxy("proxy.example.com", 8080, Some((&long, Some("x"))))),
            ),
            (
                "too many client ids",
                Box::new(|s| s.oauth_clients = vec![client("id"); MAX_CLIENTS + 1]),
            ),
            (
                "not a client id",
                Box::new(|s| s.oauth_clients = vec![client(&long)]),
            ),
            (
                "not a client id",
                Box::new(|s| s.oauth_clients = vec![client("two words")]),
            ),
            (
                "not a client id",
                Box::new(|s| {
                    s.oauth_clients = vec![OAuthClient {
                        provider: issuer,
                        ..client("id")
                    }]
                }),
            ),
        ];
        for (n, (says, wish)) in wrong.into_iter().enumerate() {
            let new = changed(&s, |new| {
                // Something that is fine goes along and must not be kept either.
                new.theme = Theme::Dark;
                wish(new);
            });
            let e = set(&s, new, false).await.unwrap_err();
            assert_eq!(e.kind, ErrorKind::Invalid, "{n}: {e:?}");
            assert!(
                e.message.contains(says) || says == "host",
                "{n}: {:?} is not about {says:?}",
                e.message
            );
            assert!(is_punctuated(&e.message), "{:?}", e.message);
            assert_eq!(s.settings(), before, "{n}");
        }
        assert_eq!(s.store.settings().await.unwrap(), *before);
        assert_eq!(stored_password(&s).await, None);
        let heard = async {
            b.event("no", |e| {
                matches!(e, AppEvent::SettingsChanged).then_some(())
            })
            .await
        };
        assert!(
            tokio::time::timeout(Duration::from_millis(50), heard)
                .await
                .is_err(),
            "nothing has changed"
        );
    });
}

#[test]
fn what_makes_sense_is_stored_and_announced() {
    run(async {
        let mut b = bench().await;
        let s = b.session.clone();
        let id = b.id;
        let answer = change(&s, |new| {
            (new.undo_send_secs, new.quiet_from, new.quiet_until) = (30, 1439, 0);
            new.default_account = Some(id);
            let google = |id: &str, secret: &str| OAuthClient {
                provider: OAuthProvider::Google,
                client_id: id.into(),
                client_secret: Some(secret.into()),
            };
            new.oauth_clients = vec![google(" 12.apps.example \n", " "), google("", "left over")];
            // Of what cannot be an emoji, nothing is kept. That is no reason to refuse the rest.
            new.recent_emoji = vec!["\u{1f600}".into(), String::new(), "x".repeat(65)];
            new.recent_emoji.extend((0..200).map(|n| format!("{n}")));
            new.language = "../de".into();
        })
        .await
        .unwrap();
        assert_eq!(answer.recent_emoji.len(), MAX_EMOJI);
        assert_eq!(answer.recent_emoji[..2], ["\u{1f600}", "0"]);
        assert_eq!(answer.language, "", "no language is called like that");
        assert_eq!(
            (answer.undo_send_secs, answer.default_account),
            (30, Some(id))
        );
        assert_eq!(
            answer.oauth_clients.len(),
            1,
            "an empty field is no client id"
        );
        assert_eq!(answer.oauth_clients[0].client_id, "12.apps.example");
        assert_eq!(answer.oauth_clients[0].client_secret, None);
        b.event("everybody hears of it", |e| {
            matches!(e, AppEvent::SettingsChanged).then_some(())
        })
        .await;
        assert_eq!(*s.settings(), answer);
        assert_eq!(s.store.settings().await.unwrap(), answer);
        for secs in UNDO_SEND {
            change(&s, |new| new.undo_send_secs = secs).await.unwrap();
        }
        set(&s, changed(&s, |new| new.auto_lock_minutes = 5), true)
            .await
            .unwrap();
        assert_eq!(s.settings().auto_lock_minutes, 5);
    });
}

#[test]
fn what_has_become_wrong_by_itself_does_not_keep_the_user_from_changing_the_rest() {
    run(async {
        let b = bench().await;
        let s = &b.session;
        // As an earlier version may have stored it. The account is gone, and so are passphrase and password.
        let old = Settings {
            undo_send_secs: 7,
            quiet_from: 5000,
            auto_lock_minutes: 10,
            default_account: Some(AccountId(4711)),
            proxy: proxy("proxy.example.com", 8080, Some(("ann", None))),
            ..Settings::default()
        };
        s.set_settings(old.clone());
        let new = change(s, |new| new.theme = Theme::Dark).await.unwrap();
        assert_eq!(
            new,
            Settings {
                theme: Theme::Dark,
                default_account: None,
                ..old
            }
        );
    });
}

#[test]
fn nothing_happens_if_nothing_is_different() {
    run(async {
        let mut b = bench().await;
        b.settled().await;
        change(&b.session, |_| {}).await.unwrap();
        let heard = async {
            b.event("no", |e| {
                matches!(e, AppEvent::SettingsChanged).then_some(())
            })
            .await
        };
        assert!(
            tokio::time::timeout(Duration::from_millis(50), heard)
                .await
                .is_err()
        );
    });
}

// ── One after the other ──

#[test]
fn changes_that_come_at_the_same_time_are_taken_in_their_order() {
    run(async {
        let b = bench().await;
        let s = &b.session;
        let seen = |days: u32| set(s, changed(s, |new| new.offline_days = days), false);
        let (one, two, three) = tokio::join!(seen(1), seen(2), seen(3));
        assert_eq!(
            [one, two, three].map(|a| a.unwrap().offline_days),
            [1, 2, 3]
        );
        assert_eq!(s.settings().offline_days, 3);
        assert_eq!(s.store.settings().await.unwrap(), *s.settings());
    });
}

#[test]
fn a_change_is_carried_out_even_if_nobody_waits_for_the_answer() {
    run(async {
        let b = bench().await;
        let s = &b.session;
        let request = change(s, |new| {
            new.proxy = proxy("127.0.0.1", 9, Some(("ann", Some("secret"))))
        });
        assert!(tokio::time::timeout(Duration::ZERO, request).await.is_err());
        b.until("it is stored", async || stored_password(s).await.is_some())
            .await;
        b.until("it is used", async || s.net().uses_proxy()).await;
        change(s, |new| new.theme = Theme::Dark).await.unwrap();
    });
}

// ── What follows ──

#[test]
fn keeping_more_brings_older_texts() {
    run(async {
        let server = FakeServer::new(Style::Folders);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        for n in 0..5 {
            server.deliver_at(
                "INBOX",
                mail("ann@example.org", &format!("Letter {n}"), "Text"),
                now - n * 100 * 86400,
            );
        }
        let b = Bench::new(server).await;
        let texts = async || b.session.store.statistics().await.unwrap().texts;
        b.until("the newest is here", async || texts().await == 1)
            .await;
        change(&b.session, |new| new.offline_days = 250)
            .await
            .unwrap();
        b.until("three are here", async || texts().await == 3).await;
        change(&b.session, |new| new.offline_days = 0)
            .await
            .unwrap();
        b.until("all are here", async || texts().await == 5).await;
    });
}

/// Writes down what it is asked for, and lets nobody through.
async fn grim_proxy() -> (u16, Arc<Mutex<Vec<String>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let heard = Arc::new(Mutex::new(Vec::new()));
    let write = heard.clone();
    tokio::spawn(async move {
        while let Ok((mut io, _)) = listener.accept().await {
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                match io.read_u8().await {
                    Ok(b) => head.push(b),
                    Err(_) => break,
                }
            }
            write
                .lock()
                .unwrap()
                .push(String::from_utf8_lossy(&head).into_owned());
            let _ = io
                .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n")
                .await;
        }
    });
    (port, heard)
}

/// Try to reach a mail server, and say what the proxy has heard of it.
async fn knock(s: &Session, heard: &Mutex<Vec<String>>) -> String {
    heard.lock().unwrap().clear();
    s.net()
        .connect("mail.example.org", 993, TlsMode::Implicit)
        .await
        .unwrap_err();
    heard.lock().unwrap().concat()
}

#[test]
fn everything_goes_through_the_new_proxy_when_the_answer_comes() {
    run(async {
        let b = bench().await;
        let s = &b.session;
        let (port, heard) = grim_proxy().await;
        let before = b.server.count(Call::List);
        change(s, |new| {
            new.proxy = proxy("127.0.0.1", port, Some(("ann", Some("tulip"))))
        })
        .await
        .unwrap();
        let said = knock(s, &heard).await;
        assert!(
            said.starts_with("CONNECT mail.example.org:993 HTTP/1.1"),
            "{said}"
        );
        assert!(
            said.contains("Proxy-Authorization: Basic YW5uOnR1bGlw\r\n"),
            "{said}"
        );
        // Accounts have connected anew.
        b.until("the list is asked for again", async || {
            b.server.count(Call::List) > before
        })
        .await;
        change(s, |new| new.proxy = proxy("127.0.0.1", port, None))
            .await
            .unwrap();
        let said = knock(s, &heard).await;
        assert!(
            said.starts_with("CONNECT") && !said.contains("Authorization"),
            "{said}"
        );
        change(s, |new| new.proxy = None).await.unwrap();
        assert!(!s.net().uses_proxy());
    });
}

#[test]
fn the_proxy_can_be_changed_while_no_server_can_be_reached() {
    run(async {
        let mut b = bench().await;
        b.server.offline(true);
        b.until("it is offline", async || !b.account().is_online())
            .await;
        let start = Instant::now();
        change(&b.session, |new| new.proxy = proxy("127.0.0.1", 9, None))
            .await
            .unwrap();
        assert!(
            start.elapsed() < Duration::from_secs(4),
            "{:?}",
            start.elapsed()
        );
        assert!(b.session.net().uses_proxy());
        b.server.offline(false);
        b.server
            .deliver("INBOX", mail("ann@example.org", "Later", "Text"));
        b.settled().await;
        assert_eq!(b.inbox().await, ["Later", "Lunch"]);
    });
}

// ── The password of the proxy ──

#[test]
fn the_password_is_kept_but_never_shown() {
    run(async {
        let b = bench().await;
        let s = &b.session;
        let answer = change(s, |new| {
            new.proxy = proxy(" 127.0.0.1 ", 9, Some(("ann", Some("tulip"))))
        })
        .await
        .unwrap();
        assert_eq!(answer.proxy, proxy("127.0.0.1", 9, Some(("ann", None))));
        assert_eq!(
            s.store.settings().await.unwrap().proxy,
            answer.proxy,
            "not among the settings either"
        );
        assert_eq!(
            (password(s), stored_password(s).await),
            (Some("tulip".into()), Some("tulip".into()))
        );
        // As the interface sends them for any other change.
        let answer = change(s, |new| new.theme = Theme::Dark).await.unwrap();
        assert_eq!(answer.proxy, proxy("127.0.0.1", 9, Some(("ann", None))));
        assert_eq!(password(s).as_deref(), Some("tulip"));
        // Another name at the same place, and another kind.
        change(s, |new| {
            new.proxy = proxy("127.0.0.1", 9, Some(("bob", None)))
        })
        .await
        .unwrap();
        change(s, |new| {
            new.proxy.as_mut().unwrap().kind = ProxyKind::Socks5
        })
        .await
        .unwrap();
        assert_eq!(
            (password(s), stored_password(s).await),
            (Some("tulip".into()), Some("tulip".into()))
        );
        assert_eq!(
            load(&s.store).await.unwrap(),
            *s.settings(),
            "the same after a restart"
        );
        // Without a login there is no password, not even one that is sent along.
        change(s, |new| {
            new.proxy = proxy("127.0.0.1", 9, None).map(|p| ProxySettings {
                password: Some("x".into()),
                ..p
            })
        })
        .await
        .unwrap();
        assert_eq!((password(s), stored_password(s).await), (None, None));
    });
}

#[test]
fn a_password_only_goes_to_the_proxy_it_was_entered_for() {
    run(async {
        let b = bench().await;
        let s = &b.session;
        change(s, |new| {
            new.proxy = proxy("127.0.0.1", 9, Some(("ann", Some("tulip"))))
        })
        .await
        .unwrap();
        for (host, port) in [("127.0.0.2", 9), ("127.0.0.1", 10)] {
            let e = change(s, |new| new.proxy = proxy(host, port, Some(("ann", None))))
                .await
                .unwrap_err();
            assert!(
                e.kind == ErrorKind::Invalid && e.message.contains("belongs to another"),
                "{e:?}"
            );
        }
        assert_eq!(
            (password(s), stored_password(s).await),
            (Some("tulip".into()), Some("tulip".into()))
        );
        change(s, |new| {
            new.proxy = proxy("127.0.0.2", 9, Some(("ann", Some("rose"))))
        })
        .await
        .unwrap();
        assert_eq!(
            (password(s), stored_password(s).await),
            (Some("rose".into()), Some("rose".into()))
        );
        change(s, |new| new.proxy = None).await.unwrap();
        assert_eq!(stored_password(s).await, None);
    });
}

/// A store in which one step goes wrong.
#[derive(Default)]
struct Shaky {
    settings: Mutex<Settings>,
    password: Mutex<Option<String>>,
    /// Steps until something happens.
    left: Mutex<usize>,
    /// Nothing works any more afterwards, instead of just this once.
    dies: bool,
    /// Pairs of address and password that could have been read after a power failure.
    seen: Mutex<Vec<(Option<String>, Option<String>)>>,
}

impl Shaky {
    fn step(&self, change: impl FnOnce()) -> Result<()> {
        let mut left = self.left.lock().unwrap();
        *left = left.saturating_sub(1);
        if *left == 0 {
            *left = if self.dies { 1 } else { usize::MAX };
            return Err(Error::storage("the disk is full"));
        }
        change();
        let host = self
            .settings
            .lock()
            .unwrap()
            .proxy
            .as_ref()
            .map(|p| p.host.clone());
        self.seen
            .lock()
            .unwrap()
            .push((host, self.password.lock().unwrap().clone()));
        Ok(())
    }
}

impl Vault for Shaky {
    async fn set_settings(&self, mut settings: Settings) -> Result<()> {
        settings = shown(&settings);
        self.step(|| *self.settings.lock().unwrap() = settings)
    }
    async fn set_password(&self, password: Option<&Secret>) -> Result<()> {
        self.step(|| *self.password.lock().unwrap() = password.map(|p| p.expose().to_owned()))
    }
}

#[test]
fn whatever_goes_wrong_while_storing_no_password_meets_the_wrong_proxy() {
    run(async {
        let with = |proxy: Option<ProxySettings>| Settings {
            proxy,
            ..Settings::default()
        };
        let all = [
            with(None),
            with(proxy("one", 1, None)),
            with(proxy("one", 1, Some(("ann", Some("for one"))))),
            with(proxy("one", 1, Some(("ann", Some("for one again"))))),
            with(proxy("two", 1, Some(("ann", Some("for two"))))),
        ];
        let fits = |(host, password): &(Option<String>, Option<String>)| match (host, password) {
            (_, None) => true,
            (Some(host), Some(password)) => password.contains(host.as_str()),
            (None, Some(_)) => false,
        };
        let mut failures = 0;
        for old in &all {
            for new in &all {
                for dies in [false, true] {
                    for step in 1..=4 {
                        let vault = Shaky {
                            dies,
                            ..Shaky::default()
                        };
                        *vault.settings.lock().unwrap() = shown(old);
                        *vault.password.lock().unwrap() =
                            login(old).map(|l| l.password.expose().to_owned());
                        *vault.left.lock().unwrap() = step;
                        let done = store(&vault, old, new).await;
                        let what = format!(
                            "{:?} -> {:?}, step {step}, dies: {dies}",
                            old.proxy, new.proxy
                        );
                        assert!(
                            vault.seen.lock().unwrap().iter().all(fits),
                            "{what}: {:?}",
                            vault.seen.lock().unwrap()
                        );
                        let wanted = if done.is_ok() { new } else { old };
                        if done.is_ok() || !dies {
                            assert_eq!(*vault.settings.lock().unwrap(), shown(wanted), "{what}");
                            let password = login(wanted).map(|l| l.password.expose().to_owned());
                            assert_eq!(*vault.password.lock().unwrap(), password, "{what}");
                        }
                        failures += usize::from(done.is_err());
                    }
                }
            }
        }
        assert!(
            failures > 50,
            "only {failures} steps have failed, so this proves little"
        );
    });
}

#[test]
fn a_store_that_does_not_work_leaves_everything_as_it_was() {
    run(async {
        let mut b = bench().await;
        let s = b.session.clone();
        let before = s.settings();
        s.store.close().await.unwrap();
        while tokio::time::timeout(Duration::from_millis(20), b.events.next())
            .await
            .is_ok()
        {}
        let e = change(&s, |new| {
            (new.theme, new.conversations) = (Theme::Dark, false)
        })
        .await
        .unwrap_err();
        assert_eq!(e.kind, ErrorKind::Storage);
        assert_eq!(s.settings(), before);
        while let Ok(Some(e)) =
            tokio::time::timeout(Duration::from_millis(20), b.events.next()).await
        {
            assert!(!matches!(e, AppEvent::SettingsChanged));
        }
    });
}

// ── The whole program ──

async fn start(dir: &std::path::Path, host: &Arc<FakeHost>) -> Arc<Inner> {
    // The first database of a process has to be opened by itself, and a bench sees to that.
    drop(Bench::idle(FakeServer::new(Style::Folders)).await);
    let inner = Inner::start(
        options(dir),
        host.clone(),
        Arc::new(Switchboard::default()),
        200,
    )
    .await
    .unwrap();
    // After a restart, a program that another test starts at this moment can still share the lock of the data.
    // The interface asks again as well.
    for _ in 0..100 {
        match inner.bootstrap().await {
            Err(e) if e.kind == ErrorKind::Conflict => {
                tokio::time::sleep(Duration::from_millis(20)).await;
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
fn a_restart_keeps_the_settings_and_the_password_of_the_proxy() {
    run(async {
        let (dir, host) = (tempfile::tempdir().unwrap(), Arc::new(FakeHost::default()));
        let (port, heard) = grim_proxy().await;
        let inner = start(dir.path(), &host).await;
        let new = Settings {
            theme: Theme::Dark,
            proxy: proxy("127.0.0.1", port, Some(("ann", Some("tulip")))),
            ..Settings::default()
        };
        let answer = inner.set_settings(new).await.unwrap();
        assert_eq!(answer.proxy.as_ref().unwrap().password, None);
        assert!(
            knock(&inner.session().unwrap(), &heard)
                .await
                .contains("Basic YW5uOnR1bGlw")
        );
        inner.stop().await;

        let inner = start(dir.path(), &host).await;
        assert!(
            knock(&inner.session().unwrap(), &heard)
                .await
                .contains("Basic YW5uOnR1bGlw")
        );
        // What the interface begins with, and sends back with the next change.
        let seen = inner.bootstrap().await.unwrap().settings;
        assert_eq!(seen, answer, "without the password");
        let again = inner.set_settings(seen).await.unwrap();
        assert_eq!(again, answer);
        let without = Settings {
            proxy: None,
            ..answer
        };
        inner.set_settings(without.clone()).await.unwrap();
        inner.stop().await;

        let inner = start(dir.path(), &host).await;
        assert_eq!(*inner.session().unwrap().settings(), without);
        assert_eq!(stored_password(&inner.session().unwrap()).await, None);
        inner.stop().await;
    });
}

#[test]
fn locking_by_itself_needs_a_passphrase() {
    run(async {
        let (dir, host) = (tempfile::tempdir().unwrap(), Arc::new(FakeHost::default()));
        let inner = start(dir.path(), &host).await;
        let wish = Settings {
            auto_lock_minutes: 5,
            ..Settings::default()
        };
        assert_eq!(
            inner.set_settings(wish.clone()).await.unwrap_err().kind,
            ErrorKind::Invalid
        );
        let passphrase = |current: Option<&str>, new: Option<&str>| SetPassphraseReq {
            current: current.map(Secret::from),
            new: new.map(Secret::from),
        };
        inner
            .set_passphrase(passphrase(None, Some("correct horse battery")))
            .await
            .unwrap();
        inner.set_settings(wish.clone()).await.unwrap();
        // It stays when the passphrase goes, and has no effect. The interface shows 0 then.
        inner
            .set_passphrase(passphrase(Some("correct horse battery"), None))
            .await
            .unwrap();
        inner
            .set_settings(Settings {
                theme: Theme::Dark,
                ..wish.clone()
            })
            .await
            .unwrap();
        assert_eq!(
            inner
                .set_settings(Settings {
                    auto_lock_minutes: 6,
                    ..wish
                })
                .await
                .unwrap_err()
                .kind,
            ErrorKind::Invalid
        );
        inner.lock().await.unwrap_err();
        inner.stop().await;
        assert_eq!(
            inner
                .set_settings(Settings::default())
                .await
                .unwrap_err()
                .kind,
            ErrorKind::Locked
        );
    });
}

#[test]
fn the_proxy_can_be_changed_while_an_account_is_being_added() {
    run(async {
        let b = bench().await;
        let s = &b.session;
        for n in 0..8 {
            let email = format!("me{n}@example.org");
            let server = FakeServer::new(Style::Folders);
            let new = proxy("127.0.0.1", 9 + n, Some(("ann", Some("tulip"))));
            let both = async {
                tokio::join!(
                    change(s, |settings| settings.proxy = new),
                    b.add_account(&email, &server)
                )
            };
            let (changed, id) = tokio::time::timeout(Duration::from_secs(20), both)
                .await
                .expect("neither waits for the other");
            assert_eq!(changed.unwrap().proxy.unwrap().port, 9 + n);
            assert!(s.account(id).is_ok());
        }
        assert_eq!(s.accounts().len(), 9);
    });
}

#[test]
fn the_program_can_quit_in_the_middle_of_a_change() {
    run(async {
        for wait in [0, 1, 3, 10, 30] {
            let mut b = bench().await;
            let s = b.session.clone();
            let request = tokio::spawn(async move {
                change(&s, |new| {
                    (new.conversations, new.offline_days) = (false, 0);
                    new.proxy = proxy("127.0.0.1", 9, Some(("ann", Some("tulip"))));
                })
                .await
            });
            tokio::time::sleep(Duration::from_millis(wait)).await;
            let start = Instant::now();
            b.session.end().await.unwrap();
            let took = start.elapsed();
            assert!(
                took < Duration::from_secs(4),
                "after {wait} ms: the end took {took:?}"
            );
            let _ = request.await.unwrap();
            // Whatever has become of it, the data is in order.
            b.session = {
                let after = tokio::time::timeout(Duration::from_secs(20), b.restart()).await;
                after.expect("it starts again");
                b.session.clone()
            };
            let now = load(&b.session.store).await.unwrap();
            assert!(password_fits(&now), "{:?}", now.proxy);
        }
    });
}

fn password_fits(s: &Settings) -> bool {
    match &s.proxy {
        None => true,
        Some(p) => p.password.as_ref().is_none_or(|p| p.expose() == "tulip"),
    }
}
