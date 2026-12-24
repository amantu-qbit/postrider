# Testbed

Real mail servers on loopback for the tests of all crates, a generator for realistic mailboxes, and a
proxy that makes connections slow or breaks them.

    sudo testbed/up        start everything; harmless if it runs already
    testbed/status         show what runs and whether it works
    sudo testbed/down      stop it, keep the mail
    sudo testbed/reset     delete all mail and start again
    sudo testbed/reset alice@full.test bob@stalwart.test     delete the mail of these users only
    testbed/check          try all features of all servers, with -v to see the answers
    testbed/bench          measure the budgets of docs/ARCHITECTURE.md with the finished engine

All of it can be called at any time and by several people at once: a lock lets one command after the
other change the testbed. The first `up` takes about ten seconds, because it downloads Stalwart
(70 MB, checked against a fixed checksum). Later ones take two to seven, or half a second if nothing
has changed.

## What it needs

Linux on x86-64 or ARM64, and on Debian or Ubuntu

    sudo apt install dovecot-imapd dovecot-pop3d dovecot-lmtpd dovecot-managesieved dovecot-sieve \
        postfix openssl python3 util-linux curl

(choose "No configuration" for Postfix). The packages start servers of their own on the standard
ports. The testbed does not use them and changes nothing in `/etc`; switch them off with
`sudo systemctl disable --now dovecot postfix` if they are not wanted.

- **Root** is needed for the scripts, because Postfix does not start without it, but not for the
  tests. The mail belongs to the owner of the repository. If that is root, as in a container, the
  servers use the user id 5000.
- **Ports** 20000 to 23999 on 127.0.0.1. `POSTRIDER_TESTBED_PORTS=24` moves them to 24000 to 27999.
- **Files** are in `testbed/run`, which git ignores. `POSTRIDER_TESTBED_RUN` names another directory,
  for instance if the path is longer than 60 characters, which is too long for Unix sockets. With
  both variables, a second testbed can run next to the first. Set them for the tests, too.
- **Memory**: about 250 MB, more after large mailboxes were written to Stalwart.

## In a test

Add `pr-testbed.workspace = true` to `[dev-dependencies]`.

```rust
use pr_testbed::Testbed;

let Some(tb) = Testbed::get() else { return };
let user = tb.user("flags");                       // a new, empty mailbox that nobody else uses
tb.deliver(&user, b"From: a@example.org\r\nSubject: Hi\r\n\r\nHello\r\n");

// Connect the code under test to tb.host() and tb.full().imaps, trusting tb.ca_der(),
// signing in as user.name with user.password, and let it mark the message as read.

let mut server = tb.imap(&user);                   // what the server really has
assert!(server.messages("INBOX")[0].has_flag("\\Seen"));
```

`Testbed::get()` finds the servers through `testbed/run/env`. If they do not run, it prints
`SKIPPED` and returns `None`, unless `POSTRIDER_TESTBED=1` is set, which makes that an error; use it
where a skipped test must not go unnoticed. `POSTRIDER_TESTBED=0` skips although they run.

Further tools for tests:

| | |
|---|---|
| `tb.user_on(Server::Minimal, "tag")` | a user on another server; `for server in Server::ALL` tries all |
| `tb.user_with_quota("tag", bytes)` | a mailbox that is full after so many bytes |
| `tb.imap(&user)` | simple IMAP client without any code of `pr-imap`: list, read and change folders, UIDs, flags and messages, for example as "another device" |
| `tb.record(&user)` | everything Dovecot gets from the user's clients, also through TLS and compression: shows which commands were really sent |
| `tb.sieve_scripts(&user)` | filters as they are on the server's disk |
| `tb.stalwart_call(json)` | JMAP with full rights, to read and change the server's state and settings |
| `tb.access_token(&user, lifetime)` | OAuth token without going through the browser flow |
| `wait_until(limit, what, check)` | for things that take a moment |

The library blocks and needs no async runtime. Its documentation (`cargo doc -p pr-testbed --open`)
describes every function.

## Servers and users

Every name is a user with the password `testbed-pass`: `anything@full.test`,
`anything@minimal.test`, `anything@stalwart.test`. The mailbox is created when it is first used.
`alice`, `bob` and `carol` exist from the start, for trying things out by hand; tests should make
their own with `tb.user(…)`. Those are deleted by `up` after three days. Names that begin with
`unknown` do not exist.

| Server | Address | IMAP TLS / STARTTLS | POP3 TLS / STLS | ManageSieve | Submission TLS / STARTTLS |
|---|---|---|---|---|---|
| Dovecot, everything on | `@full.test` | 20993 / 20143 | 20995 / 20110 | 20190 | 20465 / 20587 (Postfix) |
| Dovecot, bare IMAP4rev1 | `@minimal.test` | 21993 / 21143 | 21995 / 21110 | – | as above |
| Stalwart | `@stalwart.test` | 22993 / 22143 | 22995 / 22110 | 22190 | 22465 / 22587 |

- **JMAP**: `https://localhost:22443/jmap/session`, with push through EventSource and WebSocket.
- **Certificates** come from the CA in `run/tls/ca.pem` and are valid for `localhost`, `127.0.0.1` and
  names below the three domains. Three more IMAP ports have a certificate that must be refused: 23993
  is self-signed, 23994 has expired, 23995 is for another host.
- **Without TLS**, for tests that read or cut the conversation: IMAP 20144, 21144, 22144; POP3 20111,
  21111, 22111; ManageSieve 20191, 22191; SMTP 20025, 22025; LMTP 20024, 21024, 22024. The ports with
  STARTTLS refuse passwords before it. 20145 and 21145 do not offer STARTTLS at all: a client that was
  told to use it has to give up there.
- **Signing in**: PLAIN, LOGIN, CRAM-MD5, SCRAM-SHA-1, SCRAM-SHA-256, XOAUTH2 and OAUTHBEARER on the
  full server and Postfix; only PLAIN and LOGIN on the minimal one.
- **OAuth 2.0** server at `https://localhost:23443` (`http` on 23080), with metadata, authorization code
  with PKCE (consent is given at once, for the user in `login_hint`), refresh tokens that work once, and
  revocation. Its tokens work on the full server and Postfix, not on Stalwart, which issues its own.

The minimal server announces `IMAP4rev1` and nothing else that a client could use, puts all folders
below `INBOX.`, and has no folders with a special use.

Postfix delivers to the users of all three servers and drops mail to all other domains; nothing leaves
the machine. Some recipients have an effect, in any domain:

| Recipient | Effect |
|---|---|
| `rejected@…` | 550 at RCPT TO, always |
| `deferred@…` | 450 at RCPT TO, always |
| `full@…` | 552 at RCPT TO |
| `spam@…` | 554 after the message, if it is the only recipient |
| `busy@…` | 451 after the message, if it is the only recipient |
| `anything@bounce.test`, `unknown…@full.test` | accepted, then returned to the sender as undeliverable |
| a message over 10 MB | 552 |

## Slow and broken connections

`pr_testbed::lag::Lag` is a TCP proxy inside the test. It adds a round-trip time, limits the bandwidth,
counts round trips, and cuts, resets or stalls the connection after a number of bytes or after a text,
in either direction:

```rust
use pr_testbed::lag::{Fault, Lag, Side};

let lag = Lag::to((tb.host(), tb.full().imap_plain));
lag.set_rtt(Duration::from_millis(50));
// … connect to 127.0.0.1, port lag.port(), and synchronise …
let before = lag.round_trips();
// … synchronise again …
assert!(lag.round_trips() - before <= 2);

// The server stores the message, and the connection breaks before the client learns of it.
lag.inject(Fault::after_text(Side::Server, "+ OK").then_bytes(2));
```

Round trips are counted as the longest chain of "sent after having received", so pipelined commands
count once, on however many connections. Opening a TCP connection counts as one, a TLS 1.3 handshake as
another. Assert on round trips and not on time, and set a delay of 50 ms or more: a busy machine makes
everything slower, but does not change the count unless it holds the client up for that long. Texts can
only be found without TLS, so use the plain ports for those faults. For JMAP put the proxy in front of
`tb.jmap().https_any_port`: that port answers with the address the client came through, and a client
would leave the proxy otherwise.

The same as a program, for trying things out by hand:

    cargo run -p pr-testbed --bin lag -- --listen 127.0.0.1:9993 --rtt 50 --down 2M 127.0.0.1:20993

## Mail

`pr_testbed::generate` makes mailboxes of any size: conversations between people with different mail
programs, newsletters with heavy HTML and tracking pixels, receipts, notifications, mailing lists,
invitations, junk, mail in 26 languages, attachments and inline pictures, over several years. The same
options always give the same bytes. All people are made up, and all domains are reserved for examples.

```rust
use pr_testbed::generate::{Mailbox, Options};

let mailbox = Mailbox::new(Options::new(1, now, 3_000).owner(&user.name));
let filled = tb.fill(&user, &mailbox);             // onto the server, with folders, flags and dates
for (folder, count) in filled.folders() { /* … compare with the client … */ }
```

`filled.mails` says for every message where it is, with UID, flags, date, size, Message-ID and the number
of its conversation. The header fields connect exactly the messages with the same number, so it can be
the truth for tests of threading.

`generate::broken()` returns 133 messages that violate standards the way real ones do, or attack the
reader, each with a name and a description. `generate::foreign()` returns 210 messages in 34 character
sets, with the text they must decode to.

By hand, 100 000 messages in about seven seconds:

    cargo run --release -p pr-testbed --bin gen -- --user big@full.test --messages 100000
    cargo run -p pr-testbed --bin gen -- --files /tmp/mail --messages 500
    cargo run -p pr-testbed --bin gen -- --samples /tmp/samples

The two Dovecot servers get the files directly in their storage. Stalwart gets them through IMAP and
needs over a minute for 100 000.

## What to know about the servers

- **Dovecot** waits half a second before it tells an idle connection about new mail (`IDLE`, `NOTIFY`).
  The delay is compiled in. Measure latency on Stalwart, which takes three milliseconds.
- **Dovecot** sends the reasons for refusing a Sieve script as a literal, Stalwart as a quoted string.
- **Dovecot** closes the connection when somebody else deletes the selected folder.
- **Stalwart** calls its folders `Sent Items`, `Deleted Items` and `Junk Mail`, stores keywords in lower
  case, and adds `$hasattachment` or `$hasnoattachment` to every message.
- **All** create mailboxes when they are first used, and none copes with two connections that do so at
  once: Stalwart now and then refuses the right password, and Dovecot's delivery process crashes.
  Users from `tb.user(…)` are complete and safe. With names of your own, open every folder once on a
  single connection first; signing in is not enough.
- **Stalwart** delivers a message only once to the same user: a second one with the same Message-ID
  disappears.
- **Stalwart** refuses messages it cannot parse at all, with more than 5 000 header fields, or with a
  header over 512 KB. It has no `NOTIFY` and speaks HTTP/1.1 only.
- **Stalwart** waits up to half a second, at random, before it refuses a password, and closes the
  connection after the third. Dovecot and Postfix refuse at once here, and nobody is ever locked out.
  Real servers are less patient.

## When something does not work

`testbed/status` signs in to every server and tells which one does not do its job; `up` starts those
that have stopped. `testbed/check` tries everything described here, about 190 things in five seconds,
with Python's own mail libraries, openssl and plain sockets, and none of our code. Run it after
changing the configuration. Logs are in `testbed/run/log`, and `up` empties those over 200 MB; the
name given to `tb.user(…)` is part of the user name there. To look at a mailbox with Dovecot's own
tools:

    sudo doveadm -c testbed/run/full/dovecot.conf fetch -u alice@full.test "uid flags hdr.subject" mailbox INBOX

Stalwart is managed at `http://127.0.0.1:22080/jmap` as `admin` with the usual password, through
`tb.stalwart_call(…)` or `lib/stalwart-admin.py`. Changes to `conf/` take effect with the next `up`. A
change to Stalwart's settings deletes its mailboxes.
