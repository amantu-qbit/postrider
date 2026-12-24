# Developing Postrider

A Rust core, and an interface in Svelte that runs in the webview your system already has ([Tauri](https://tauri.app)).
[ARCHITECTURE.md](ARCHITECTURE.md) is the place to start reading; [ENGINE.md](ENGINE.md) goes into the engine.

## Building

You need Rust 1.98, Node 22 and, on Linux, WebKitGTK 4.1.

```bash
sudo apt install clang mold make perl libwebkit2gtk-4.1-dev      # on Debian or Ubuntu
npm --prefix ui ci
npm --prefix ui run build
cargo build --release -p postrider
./target/release/postrider
```

### Making a release

1. Set `version` in `Cargo.toml`, run `cargo check` so that `Cargo.lock` follows, and describe what is new in
   [`CHANGELOG.md`](../CHANGELOG.md).
2. Push that to `main`.
3. On GitHub, open *Actions → Release → Run workflow*, tick *Make a release* and start it. Pushing a tag with the same
   version does the same: `git tag v0.1.0 && git push origin v0.1.0`.

[`release.yml`](../.github/workflows/release.yml) does the rest: it waits for the tests of that commit, makes the
installers for all systems, installs and starts each of them on a fresh machine, and only then creates the release. To
try it without a release, start it the same way without the tick.

## Where things are

```
crates/      the core: one crate per protocol, plus MIME, cryptography, store, engine
apps/        the desktop program (Tauri), and a bridge that serves the same engine to tests
ui/          the interface (Svelte, TypeScript)
testbed/     real mail servers for the tests: Dovecot, Postfix, Stalwart
docs/        ARCHITECTURE.md is the place to start
```

## Tests

```bash
testbed/up                         # Dovecot, Postfix and Stalwart on this computer
cargo test --workspace
npm --prefix ui run check && npm --prefix ui test
npm --prefix ui run e2e            # the interface with a pretended engine
npm --prefix ui run e2e:real       # the interface, the engine and the servers together
testbed/bench                      # speed and memory
```

Without `testbed/up` the tests that need servers skip themselves; `POSTRIDER_TESTBED=1` makes that an error.

`HISTORIES=100 cargo test -p pr-bridge --test histories` lets a user, another device and a bad line work on one mailbox at
random, kills the program in between, and then compares both sides: every message is there once, where its last owner has put
it, and nothing was sent twice.

## Budget

40 MB for the core at rest, 5 ms for a page of the list, 100 ms from the server's announcement of a message to the
screen. `testbed/bench` measures it.

Measured for 0.2.0 on Linux, with mail servers on the same computer and 200 messages in each account: 45 MB at rest with
one account, 51 MB with five. From adding an account to a full first page of mail: 0.08 s over JMAP, 0.22 s over IMAP. The
window is not part of that. `cargo test --profile bench-fast -p pr-engine --test real measuring:: -- --ignored
--nocapture --test-threads 1` repeats it.

## Known gaps

* **Tried with real servers, not yet with the big providers.** The tests run against Dovecot, Postfix, Stalwart and
  grommunio. Google, Outlook.com, iCloud, Yahoo or Fastmail have never seen it; what they do differently is written after
  their documentation. Microsoft Graph was tested against a stand-in only, and Exchange Web Services never against a
  Microsoft server.
* **Only Linux is tested.** The installers for macOS and Windows are made by GitHub Actions; nobody has used them yet. They
  are not signed by a known publisher, so both systems warn before the first start.
* ActiveSync, Kerberos, public folders, shared mailboxes and archives of Exchange are not supported.
* It keeps its own address book, but does not sync contacts.
* Calendars show and change events. It does not invite guests to them, and does not show tasks. An invitation is answered in
  the mail and not in the calendar. Calendar servers that only take Digest sign-ins cannot be used, nor can calendars over
  Exchange Web Services. The calendars of Google and Microsoft have not been tried with the real services.
* S/MIME does not check whether a certificate was revoked. Smart cards are not supported, neither for S/MIME nor for
  OpenPGP.
* Three kinds of servers cannot announce new mail to a program like this, so they are asked: Microsoft Graph every 15
  seconds; IMAP without IDLE every 20 seconds while you are at the window, and every two minutes otherwise; POP3 every
  two minutes, because that means signing in each time. A click on "Sync now" asks at once.
* No native speaker has checked the translations. See [Translating](TRANSLATING.md).
* The AppImage has no sandbox around the webview; prefer the packages.

