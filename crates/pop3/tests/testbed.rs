//! Against real servers: two Dovecots and Stalwart. What they have is read by an independent
//! IMAP client.

mod common;

use common::{Dice, Sink, Store, Tokens, backfill, content_of, message, request, sync};
use pr_net::{NetContext, NetOptions};
use pr_pop3::Pop3Provider;
use pr_testbed::{
    Server, Testbed, User, generate,
    lag::{Fault, Lag, Side},
};
use pr_types::{
    AuthMethod, Credential, CredentialSource, ErrorKind, MailProvider, Priority, RemoteContent,
    RemoteOp, RemoteRef, ServerConfig, StaticCredential, TlsMode,
};
use std::{
    collections::BTreeSet,
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

const SERVERS: [Server; 3] = [Server::Full, Server::Minimal, Server::Stalwart];

fn net(tb: &Testbed) -> NetContext {
    NetContext::new(NetOptions {
        extra_roots: vec![tb.ca_der().to_vec().into()],
        ..NetOptions::default()
    })
    .unwrap()
}

fn password(user: &User) -> Arc<dyn CredentialSource> {
    let password = Credential::Password(user.password.as_str().into());
    Arc::new(StaticCredential(password))
}

fn config(user: &User, port: u16, tls: TlsMode, auth: AuthMethod) -> ServerConfig {
    ServerConfig {
        host: "localhost".into(),
        port,
        tls,
        username: user.name.clone(),
        auth,
    }
}

fn provider(tb: &Testbed, user: &User) -> Pop3Provider {
    let port = tb.ports(user.server).pop3s;
    let config = config(user, port, TlsMode::Implicit, AuthMethod::Auto);
    Pop3Provider::new(net(tb), config, password(user))
}

/// All messages in the inbox, sorted, the way they are sent through POP3.
fn raws(tb: &Testbed, user: &User) -> Vec<Vec<u8>> {
    let mut imap = tb.imap(user);
    let uids = imap.uids("INBOX");
    let raws = uids.iter().map(|uid| imap.raw("INBOX", *uid));
    let mut raws: Vec<_> = raws.map(|raw| as_sent(user, raw)).collect();
    raws.sort();
    raws
}

/// A message always ends with a line there. And Stalwart makes a proper line end of every LF.
fn as_sent(user: &User, raw: Vec<u8>) -> Vec<u8> {
    let mut raw = match user.server {
        Server::Stalwart => {
            let mut repaired = Vec::new();
            for byte in raw {
                if byte == b'\n' && repaired.last() != Some(&b'\r') {
                    repaired.push(b'\r');
                }
                repaired.push(byte);
            }
            repaired
        }
        Server::Full | Server::Minimal => raw,
    };
    if !raw.ends_with(b"\r\n") {
        raw.extend(b"\r\n");
    }
    raw
}

/// Shows where two sorted lists of messages differ.
fn compare(here: &[Vec<u8>], there: &[Vec<u8>]) {
    let text = |raw: &[u8]| raw.escape_ascii().to_string();
    for (a, b) in here.iter().zip(there).filter(|(a, b)| a != b).take(6) {
        let at = a
            .iter()
            .zip(b)
            .position(|(x, y)| x != y)
            .unwrap_or(a.len().min(b.len()));
        let part = |raw: &[u8]| text(&raw[at.saturating_sub(30)..raw.len().min(at + 30)]);
        println!(
            "{} and {} bytes, from {at}: {:?} <> {:?}",
            a.len(),
            b.len(),
            part(a),
            part(b)
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn every_way_to_sign_in() {
    let Some(tb) = Testbed::get() else { return };
    use AuthMethod::{Auto, CramMd5, Login, OAuth2, Plain, ScramSha1, ScramSha256};
    for server in SERVERS {
        let user = tb.user_on(server, "pop-auth");
        let ports = tb.ports(server);
        let methods: &[AuthMethod] = match server {
            Server::Full => &[Auto, Plain, Login, CramMd5, ScramSha1, ScramSha256, OAuth2],
            Server::Minimal => &[Auto, Plain, Login],
            Server::Stalwart => &[Auto, Plain],
        };
        for &auth in methods {
            for (port, tls) in [
                (ports.pop3s, TlsMode::Implicit),
                (ports.pop3, TlsMode::StartTls),
                (ports.pop3_plain, TlsMode::None),
            ] {
                let credentials = match auth {
                    OAuth2 => {
                        let token = tb.access_token(&user, Duration::from_secs(60));
                        Arc::new(StaticCredential(Credential::Bearer(token.into())))
                    }
                    _ => password(&user),
                };
                let config = config(&user, port, tls, auth);
                let mail = Pop3Provider::new(net(&tb), config, credentials);
                let caps = mail.verify().await;
                let caps = caps.unwrap_or_else(|e| panic!("{server:?} {auth:?} {tls:?}: {e:?}"));
                assert!(caps.drop_box);
                let is_encrypted = mail.security().unwrap().contains("TLS");
                assert_eq!(is_encrypted, tls != TlsMode::None);
                mail.close().await;
            }
        }
        // Not with a wrong password, whichever way.
        for &auth in methods.iter().filter(|a| **a != OAuth2) {
            let wrong = Credential::Password("wrong".into());
            let config = config(&user, ports.pop3s, TlsMode::Implicit, auth);
            let mail = Pop3Provider::new(net(&tb), config, Arc::new(StaticCredential(wrong)));
            let error = mail.verify().await.unwrap_err();
            assert_eq!(
                error.kind,
                ErrorKind::Auth,
                "{server:?} {auth:?}: {error:?}"
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_expired_token_is_renewed() {
    let Some(tb) = Testbed::get() else { return };
    let user = tb.user("pop-token");
    let token = |lifetime| {
        let token = tb.access_token(&user, Duration::from_secs(lifetime));
        &*token.leak()
    };
    for (tokens, is_fine) in [
        (vec![token(0), token(60)], true),
        (vec![token(0), token(0), token(60)], false),
    ] {
        let config = config(
            &user,
            tb.full().pop3s,
            TlsMode::Implicit,
            AuthMethod::OAuth2,
        );
        let mail = Pop3Provider::new(net(&tb), config, Tokens::new(&tokens));
        match mail.verify().await {
            Ok(_) => assert!(is_fine),
            Err(e) => assert!(!is_fine && e.kind == ErrorKind::Auth, "{e:?}"),
        }
    }
}

/// The password is not sent if the encryption or the certificate is not what it should be.
#[tokio::test(flavor = "multi_thread")]
async fn never_without_encryption() {
    let Some(tb) = Testbed::get() else { return };
    let user = tb.user("pop-tls");
    // A server far away that does not offer any.
    let port = tb.full().pop3_plain;
    let mut config = config(&user, port, TlsMode::None, AuthMethod::Auto);
    config.host = "mail.example.org".into();
    let mail = Pop3Provider::new(net(&tb), config.clone(), password(&user));
    let error = mail.verify().await.unwrap_err();
    assert_ne!(error.kind, ErrorKind::Auth, "{error:?}");
    // Nobody we know has signed these.
    config.host = "localhost".into();
    for (port, tls) in [
        (tb.full().pop3s, TlsMode::Implicit),
        (tb.full().pop3, TlsMode::StartTls),
    ] {
        (config.port, config.tls) = (port, tls);
        let strangers = NetContext::new(NetOptions::default()).unwrap();
        let mail = Pop3Provider::new(strangers, config.clone(), password(&user));
        let error = mail.verify().await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::Certificate, "{error:?}");
    }
    // Encryption begins at another port.
    (config.port, config.tls) = (tb.full().pop3, TlsMode::Implicit);
    let mail = Pop3Provider::new(net(&tb), config, password(&user));
    let error = mail.verify().await.unwrap_err();
    println!("{error:?}");
    assert_ne!(error.kind, ErrorKind::Auth);
    assert!(tb.record(&user).sessions().is_empty());
}

/// Broken and foreign mail comes through byte by byte, and so do its parts.
#[tokio::test(flavor = "multi_thread")]
async fn everything_as_the_server_has_it() {
    let Some(tb) = Testbed::get() else { return };
    for server in SERVERS {
        let user = tb.user_on(server, "pop-all");
        let broken = generate::broken().into_iter().map(|b| b.raw);
        let foreign = generate::foreign().into_iter().map(|f| f.raw).step_by(5);
        let mut dice = Dice(1);
        let odd = (0..30).map(|n| message(n, &mut dice));
        let mails = foreign.chain(odd);
        let mails: Vec<Vec<u8>> = match server {
            // It refuses some of the broken ones.
            Server::Stalwart => mails.collect(),
            Server::Full | Server::Minimal => mails.chain(broken).collect(),
        };
        let mut imap = tb.imap(&user);
        for raw in &mails {
            // Servers have different opinions on how to repair a lonely CR.
            let raw = pr_mime::canonical_line_endings(raw);
            let is_whole = raw.windows(2).all(|w| w[0] != b'\r' || w[1] == b'\n');
            // One that is larger than what a store has to take at once is a test of its own.
            if is_whole && !raw.is_empty() && raw.len() < 4_000_000 && !raw.contains(&0) {
                imap.append("INBOX", &raw, &[], Some(now()));
            }
        }
        let expected = raws(&tb, &user);
        let count = expected.len();
        assert!(count > 40, "{count}");

        let store = Store::default();
        let mail = provider(&tb, &user);
        let start = Instant::now();
        let new = sync(&mail, &store).await.unwrap();
        let old = backfill(&mail, &store).await.unwrap();
        println!("{server:?}: {new} + {old} in {:?}", start.elapsed());
        let here = store.raws();
        compare(&here, &expected);
        let differing = here.iter().zip(&expected).filter(|(a, b)| a != b).count();
        assert!(
            here == expected,
            "{server:?}: {differing} of {count} differ"
        );
        assert_eq!(sync(&mail, &store).await.unwrap(), 0);

        // The same messages one by one.
        let mut parts = 0;
        let rows: Vec<_> = store.rows.lock().unwrap().values().cloned().collect();
        for row in rows.iter().step_by(4) {
            let raw = content_of(row).unwrap();
            let mut out = Vec::new();
            let whole = mail.fetch_raw(&row.r#ref, Priority::Interactive, &mut out);
            assert_eq!(whole.await.unwrap(), raw.len() as u64);
            assert!(out == raw);
            let all = pr_mime::parse_message(raw).parts;
            for part in all.iter().filter(|p| p.id.len() < 8).take(5) {
                let mut out = Vec::new();
                let fetched = mail.fetch_part(&row.r#ref, part, Priority::Interactive, &mut out);
                match fetched.await {
                    Ok(_) => assert!(Some(out) == pr_mime::part_bytes(raw, &part.id)),
                    // Of a structure that is broken in a way for which there is no right answer.
                    Err(e) => assert_eq!(e.kind, ErrorKind::NotFound, "{e:?}"),
                }
                parts += 1;
            }
        }
        assert!(parts > 15);
        let requests = (0..).zip(&rows).map(|(n, row)| request(n, &row.r#ref));
        let sink = Sink::default();
        mail.fetch_content(requests.take(60).collect(), Priority::Interactive, &sink)
            .await
            .unwrap();
        for (n, content) in sink.0.into_inner().unwrap() {
            let raw = content_of(&rows[n as usize]).unwrap();
            assert!(matches!(content, Ok(RemoteContent::Raw(found)) if found == raw));
        }
        mail.close().await;
        tb.remove(&user);
    }
}

fn now() -> i64 {
    let since = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    since.unwrap().as_secs() as i64
}

/// Mail that is delivered the usual way: it shows up, with the time at which it arrived.
#[tokio::test(flavor = "multi_thread")]
async fn new_mail() {
    let Some(tb) = Testbed::get() else { return };
    for server in SERVERS {
        let user = tb.user_on(server, "pop-new");
        let mail = provider(&tb, &user);
        let store = Store::default();
        // The account is empty at first.
        assert_eq!(sync(&mail, &store).await.unwrap(), 0);
        assert_eq!(backfill(&mail, &store).await.unwrap(), 0);
        let mut dice = Dice(1);
        for n in 0..4 {
            tb.deliver(&user, &message(n, &mut dice));
            // Until the session of the last check has ended the server shows what it had then.
            assert_eq!(sync(&mail, &store).await.unwrap(), 1, "{server:?} {n}");
        }
        assert!(store.raws() == raws(&tb, &user));
        if server == Server::Stalwart {
            // Leaves no trace in the message when it is delivered this way.
            continue;
        }
        let rows = store.rows.lock().unwrap();
        for row in rows.values() {
            assert!((now() - row.received_at).abs() < 60, "{server:?}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn deletes_what_was_asked_for() {
    let Some(tb) = Testbed::get() else { return };
    for server in SERVERS {
        let user = tb.user_on(server, "pop-delete");
        let mut dice = Dice(1);
        let mails: Vec<_> = (0..40).map(|n| message(n, &mut dice)).collect();
        tb.deliver_all(&user, mails.iter().map(Vec::as_slice));
        let store = Store::default();
        let mail = provider(&tb, &user);
        sync(&mail, &store).await.unwrap();
        let mut left = raws(&tb, &user);
        compare(&store.raws(), &left);
        assert!(store.raws() == left && left.len() == 40);
        // Some are deleted by somebody else, so that numbers change.
        let mut imap = tb.imap(&user);
        let uids = imap.uids("INBOX");
        for uid in [uids[3], uids[4], uids[20]] {
            let raw = as_sent(&user, imap.raw("INBOX", uid));
            left.retain(|r| *r != raw);
            imap.expunge("INBOX", &[uid]);
        }
        let mut refs = Vec::new();
        for _ in 0..10 {
            let raw = left.remove(dice.below(left.len()));
            refs.extend(store.refs_of(&raw));
        }
        let op = RemoteOp::Discard { refs: refs.clone() };
        let outcome = mail.apply(op, false).await.unwrap();
        assert!(outcome.failed.is_empty() && outcome.missing.is_empty());
        assert!(raws(&tb, &user) == left, "{server:?}");
        let op = RemoteOp::Discard { refs };
        assert!(mail.apply(op, true).await.unwrap().failed.is_empty());
        assert_eq!(sync(&mail, &store).await.unwrap(), 0);
        assert!(raws(&tb, &user) == left && store.len() == 40);
    }
}

/// The connection breaks at random places while mail is fetched and deleted. What is here is
/// complete, what was deleted is what was asked for, and in the end nothing is missing.
#[tokio::test(flavor = "multi_thread")]
async fn interrupted() {
    let Some(tb) = Testbed::get() else { return };
    let mut dice = Dice(4);
    for server in SERVERS {
        let user = tb.user_on(server, "pop-cut");
        let lag = Lag::to((tb.host(), tb.ports(server).pop3));
        let config = config(&user, lag.port(), TlsMode::StartTls, AuthMethod::Auto);
        let (mut broken, mut worked, mut unclear) = (0, 0, 0);
        let mut mail = Pop3Provider::new(net(&tb), config.clone(), password(&user));
        let store = Store::default();
        let mut all: Vec<Vec<u8>> = Vec::new();
        for round in 0..25 {
            let mails: Vec<_> = (0..6).map(|n| message(round * 6 + n, &mut dice)).collect();
            tb.deliver_all(&user, mails.iter().map(Vec::as_slice));
            let before = raws(&tb, &user);
            all.extend(before.iter().cloned());
            if dice.below(3) > 0 {
                let side = [Side::Client, Side::Server][dice.below(2)];
                let limit = if side == Side::Client { 2500 } else { 9000 };
                lag.inject(Fault::after_bytes(side, dice.below(limit) as u64));
            }
            let outcome = async {
                sync(&mail, &store).await?;
                backfill(&mail, &store).await
            };
            match outcome.await {
                Ok(_) => {
                    worked += 1;
                    assert!(before.iter().all(|raw| store.refs_of(raw).len() == 1));
                }
                Err(e) => {
                    broken += 1;
                    assert_eq!(e.kind, ErrorKind::Network, "{e:?}");
                }
            }
            let some = before.iter().filter(|_| dice.below(3) == 0);
            let refs: Vec<RemoteRef> = some.flat_map(|raw| store.refs_of(raw)).collect();
            let is_chosen = |raw: &Vec<u8>| store.refs_of(raw).iter().any(|r| refs.contains(r));
            let expected: Vec<_> = before.iter().filter(|r| !is_chosen(r)).cloned().collect();
            lag.clear_faults();
            if dice.below(3) > 0 {
                let side = [Side::Client, Side::Server][dice.below(2)];
                lag.inject(Fault::after_bytes(side, dice.below(3500) as u64));
            }
            let op = RemoteOp::Discard { refs: refs.clone() };
            let outcome = mail.apply(op, false).await;
            lag.clear_faults();
            // Dovecot finishes what it has begun even if nobody is listening any more.
            tokio::time::sleep(Duration::from_millis(50)).await;
            let after = raws(&tb, &user);
            match outcome {
                Ok(outcome) => {
                    worked += 1;
                    assert!(outcome.failed.is_empty() && outcome.missing.is_empty());
                    assert!(after == expected, "{server:?} {round}");
                }
                Err(e) => {
                    broken += 1;
                    assert_eq!(e.kind, ErrorKind::Network, "{e:?}");
                    unclear += usize::from(after != before);
                    assert!(after == before || after == expected, "{server:?} {round}");
                }
            }
            if dice.below(6) == 0 {
                mail = Pop3Provider::new(net(&tb), config.clone(), password(&user));
            }
        }
        sync(&mail, &store).await.unwrap();
        backfill(&mail, &store).await.unwrap();
        println!("{server:?}: {worked} worked, {broken} were interrupted, {unclear} deleted then");
        assert!(worked > 10 && broken > 5);
        let here = store.raws();
        let distinct: BTreeSet<_> = here.iter().collect();
        assert_eq!(distinct.len(), here.len(), "nothing twice");
        assert!(raws(&tb, &user).iter().all(|raw| here.contains(raw)));
        // Everything that was ever there, except what somebody deleted before we had it.
        assert!(here.iter().all(|raw| all.contains(raw)));
    }
}
