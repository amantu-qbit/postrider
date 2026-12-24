# Inside the engine

`docs/ARCHITECTURE.md` says what the engine has to achieve. This document says how `crates/engine` is
divided, so that its parts can be built and changed independently, and what it needs from the store.

## Shape

```
Engine ── Inner ── Phase::Closed(StoreState)          locked, no key, damaged
                └─ Phase::Open(Session)               everything below exists only while the data is open
                     ├─ Store
                     ├─ NetContext
                     ├─ Settings
                     ├─ Keys                          private keys in memory, choosing keys for recipients
                     ├─ Accounts ── Account           one per account
                     │                ├─ Link         provider, submitter, filter client, credentials
                     │                ├─ turn         only its holder may sync, backfill or apply
                     │                ├─ worker task
                     │                └─ watch task
                     ├─ Outbox task
                     └─ Timers task                   snooze, cleaning up, automatic locking
```

A `Session` is created by opening the store and ends as a whole: every task belongs to it and is
stopped with it. Nothing keeps a `Store` or a key alive after that.

| File | What it does |
| --- | --- |
| `lib.rs`, `host.rs`, `events.rs`, `keyring.rs`, `paths.rs` | outer interface, key handling, permitted paths |
| `api.rs` | `impl Api for Engine`: one line per method, which checks that the interface is not locked and calls the session |
| `app.rs`, `app/clocks.rs` | opening, locking, passphrase, reset, quitting, bootstrap, diagnostics; noticing sleep and a clock that was set |
| `session.rs`, `session/` | `Session`, telling the UI about changes, starting and stopping tasks; `changing`: starting, stopping and replacing accounts; `network`: the way to the network, as the settings want it |
| `compute.rs` | work that keeps a processor busy, on blocking threads, with panics turned into errors |
| `tasks.rs` | tasks that belong to a session or an account and end with it |
| `account/` | `Account`: `link` (from the settings to connections, passwords and tokens), `worker` (what is done), `plan` (what comes next, and what rests), `due` (what others want), `answer` (waiting for a server), `watch`, `backoff`, `status`, `intake` (from the server to the store), `read` (parsing), `texts` |
| `setup/` | `accounts.*` that need a server: discovery, signing in, certificates, adding, changing and removing accounts. Everything is tried first and stored then |
| `accounts/` | what belongs to an account that works: order, `identities.*`, how full it is, the automatic reply |
| `settings/`, `diagnostics/` | the settings and what follows from a change; how the program is doing |
| `mailboxes/` | `mailboxes.*`: creating, renaming, emptying; `delete`, which takes the mail out first; `export` into mbox files, `import` from them and from `.eml` files, `long` for what both have in common: one at a time, progress, stopping, waiting for a connection |
| `lists.rs`, `search/` | `threads.list` and its coverage; `servers`, which asks servers about queries and about mailboxes that are not kept here; `suggest` |
| `reading/` | `threads.get`, `messages.*`, `attachments.*`, `senders.*`, pictures. `decoded` is the only place that decides what a message says and how far to trust it |
| `links/` | leaving for a web page: what is odd about an address, and which newsletter services are known |
| `actions.rs`, `actions/` | `actions.*`, and what the user is told when a server refuses |
| `arrivals/` | new mail: filters, tabs, learning keys and people, forwarding once, notifications |
| `rules/` | `rules.*`: checking filters, what they mean for a message, applying one to older mail |
| `filters/` | filters and automatic replies on servers: translating them, keeping both sides equal, forwarding once |
| `writing/` | `compose.*`, `drafts.*`, `templates.*`: building messages |
| `outbox/` | `compose.send`, `outbox.*`: `sender` hands out what is due, `road` knows which servers can be reached, `filing` sees to the copy in Sent; `post` for letters of the program, `finish` for its end |
| `people/` | `contacts.*`, and reading and writing address books: vCard, and `table` for CSV |
| `keys/` | `keys.*`, `compose.check_recipients`, looking keys up, opening and protecting messages |
| `calendar/` | `calendars.*`, `events.*`: `find` (where the calendars of an account are, and who may get its password), `sources` (connecting and removing), `sync` (one task per source, both ways, and what happens when two have changed the same event), `events` (showing, changing, undoing), `invites`, `remind` |
| `notify.rs` | whether the user is told something, and how much of it |
| `timers/` | everything that happens because time passes: snoozed mail, and what the store does when nobody waits |
| `testing/` | a mail server in memory, and a session around it |

## Rules that hold everywhere

* **Telling.** Whatever writes to the store gets `Changes` back and hands them to `Session::tell`, the
  only place that turns them into events. Nobody sends `ThreadsChanged` or `Counts` by hand. The first one who
  listens also hears the last few hundred events since the start, notifications before anything else.
* **The turn.** `sync`, `backfill` and `apply` of an account need `Account::turn().await`. It is a fair
  lock: the worker holds it for one piece of work of well under a second and lets go, so a request
  from the interface waits for one piece at most. Never hold it while waiting for the user, a timer or
  another account. Reading (`fetch_*`, `search`) and `submit` need no turn. Whoever asks for the list of
  mailboxes or changes one keeps the turn until the store has the answer, or an older answer that comes later
  would take the change back.
* **Local first.** A method of the interface that changes mail writes to the store, tells, nudges the
  account, and returns. It never waits for a server unless its documentation says so.
* **Waiting for a server.** Every call to a provider goes through `Account::answer`, which lets go of it when the
  connection has not survived a sleep or a change of the network. What arrives meanwhile is counted (`Arriving`), so
  that a long download is not taken for a dead one. Only sending waits as long as it takes, because letting go would
  leave it open whether the message is out.
* **Errors.** How a call has ended is reported with `Account::heard`, which decides about the account's status, and
  sees to it that the connection is given back one day. Methods return an error as well, if somebody is waiting.
* **Strangers' data.** Parsing, rendering, decrypting and verifying run through `compute`, one step per
  call. A message that made a step panic is marked in the store as unreadable by this version. `compute` has only
  a few places, so nothing that is waited for inside of it may need another one, or everybody waits for ever. Whoever
  encrypts a message reads it at the same time: all of its parts have to be ready before that (`writing::Spool`).
* **Cancelling.** A request may be dropped at any `await`. What must not stop halfway runs in a task of
  the session. Opening, closing and erasing the data run in tasks that belong to nobody, one after the other
  (`Inner::change`): half a session would keep the data in use, and nobody could open it again.
* **Time.** Deadlines that matter to the user are stored as wall-clock time and compared with it, because
  a laptop sleeps. `Session::now()` is the only clock, so tests can move it. Every 10 s `app/clocks.rs` compares it
  with the time that has passed. If they differ by more than a second, whoever waits for a deadline looks again
  (`Session::time_jumped`), and whoever does not trust a server because of its certificate asks it again; after a
  sleep all connections are replaced (`wake`). Automatic locking believes the
  clock that has gone further: neither a night with the lid closed nor a clock that is set back may keep the mail open.

## Account

`Link` is made from an `AccountConfig` and never changes; new settings make a new `Account`. A disabled
account has a link, too, but no tasks, and its link refuses to connect.

The worker is a loop: take the turn, do the most urgent piece of work, let go. `plan.rs` decides, in this
order:

1. **operations** from the queue, until none is ready. `sync_first` puts those scopes in front. After every sync
   the queue is looked at again, because any of them can bring the address an operation has been waiting for.
   No sync covers a mailbox that is not kept here. If something was put there and the server has not said where it is
   now, the newest messages in it are looked at once, or nothing else could be done with this one.
2. **asking** with `changed` in which scopes something has happened, all that are due soon in one go.
3. **sync** of the scope the user is looking at, of those that operations wait for, and of the inbox.
4. **mailboxes**, if the list is due: after connecting, when the server says so, when a scope or an
   operation is answered with `NotFound`, and every 15 minutes. The turn is held until the store has taken the list
   over and the provider has been told what is kept of it (`scopes`), because from the moment it has listed them a
   provider calls mailboxes and labels by their new names.
5. **the first pages** of older mail of the inbox and of the mailbox on the screen, one `backfill` after the other until
   500 messages or ten portions have come. The first sync brings fewer messages than it takes to fill the screen with
   conversations, and somebody who has just added an account looks at exactly this list. Where one scope feeds several
   mailboxes (Google, JMAP) it is read by date, and what is in the inbox may come last. So if the server has more in the
   mailbox on the screen, and there is not a screen full of it here, its newest 100 messages are looked for first with
   `search`: once per mailbox, and beside the worker, which waits 5 s for them at most.
6. **sync** of the other scopes with changes, by `rank`.
7. **texts** somebody waits for but could not get earlier, then those missing in the offline window,
   newest first: at most 50 or 256 KiB per piece.
8. **discard** what has been long enough on a drop box.
9. **backfill** of the mailbox on the screen and then by `rank`, one chunk per piece.

Without work it waits for a nudge or the next poll. 60 s after the last work, its own or that of a request, idle
connections are given back, once, whatever is asked meanwhile. After that one that only serves to ask whether there is
anything new stays open, if the next question comes within five minutes: otherwise asking every two minutes would mean
to sign in 720 times a day, which costs a server far more than a connection on which nothing happens. A drop box always
gets it back, because nobody else gets in as long as it is open.

Nothing is synced before the first list of mailboxes has arrived: a scope without mailboxes is not a scope.
A mailbox that a server mentions during a sync (`RemoteChange::Mailbox`) belongs to the scope that mentioned it
from that moment, in the store and in the engine, which loads its scopes again at once. Otherwise a removal
in it would be taken for one from another place, and as the state has moved on nobody would say it twice.

After connecting it asks `changed` for all scopes with a state and syncs only what is named. The watch
task runs beside the worker with its own backoff; when it reports `Listening`, the scopes it covers
are asked about once more and the mailboxes are listed, because something may have happened in between.
As long as the server is not listening, for whatever reason, the inbox and the mailbox on the screen are asked every
2 minutes and the rest every 10; otherwise everything once an hour, in case an announcement got lost. If a provider
wants other intervals, `SyncScope::poll` says so, and that of the inbox also holds for the mailbox on the screen. They
depend on whether it can listen, which may only turn out when it tries: some servers allow too few connections. So
when `watch` ends with `Unsupported`, and when it works again, the provider is asked for its scopes once more, and what
is shorter than before counts at once.

While somebody uses the interface (`Engine::active`), and for five minutes after that, these two mailboxes of a server
that is not listening are asked every 20 s, and at once when they come back to it after a longer time: on an open
connection that costs some 200 bytes each. Drop boxes are left out, because each time costs a sign-in and many of them
count those, and so is, until the account is started again, every server that has ever answered `RateLimited`.

Whoever asks for news (`accounts.sync_now`) gets more than what the server says by itself: the inbox and the mailbox on
the screen are due as well (`Wanted::look`), because a server without CONDSTORE does not say that a flag has changed.

A scope that was asked about and not named has not changed, which is as good as a sync that finds nothing. The store
is told (`scopes_unchanged`), because it forgets a message that has disappeared from its mailbox only when all others
have been looked at since, and the list of mailboxes, too: it may have been moved.

A mailbox that is missing in the list is not deleted at once, because servers leave some out while a disk
or a part of the network is missing. If it has a scope of its own, `sync` has to say `NotFound` as well;
otherwise the next list, 10 s later, has to agree.

### When something does not work

Some servers have a folder with a broken index, a message one of their processes dies of, or a change they
cannot carry out, and they have it for years. None of that may stop the rest, and none of it may make us sign
in all the time, because that locks accounts. So a failure belongs to the smallest thing that can be to blame,
and only that rests (`Worker::blame`; the pauses are in `plan/trouble.rs` and `backoff.rs`).

* **The connection or the piece.** When a connection is lost, the server is asked whether it is there. If not, the
  whole account is offline and tries again after 1 s, later after up to 5 min, or as late as `retry_after` says.
  If it is, only this piece of work rests: 1 s, because it may have been a coincidence, and then a minute, two, and
  so on up to an hour; the inbox never longer than 5 min. After a clear answer that it does not work it rests a
  minute, five, and up to an hour. Three losses in a row without any answer in between count as a server that is
  not there.
* **Refusals.** `Auth`, `Certificate` and `TlsRequired` are taken at their word at first: the account shows the error and
  tries again after 5 min, 30 min and then every 2 h, so that no server locks the user out. If it lets us in
  after that and refuses the same thing again, it was not about the password, and only the piece rests.
  After the last two nobody has been told a password yet, and as a rule it is the network of a hotel in which somebody
  else answers, so the next attempts are after 20 s, a minute, and at most 15 min. While nothing can be stored on this
  device the next attempts are after 15 s, 30 s, and at most 2 min: that burdens no server.
  Connections often go on for days after the password was changed or the account was blocked. So when the watch or a
  request is refused, the worker opens a new one at once to find out.
  `RateLimited` concerns the account the first time and the piece from the second time on.
* **Mailboxes.** `StateExpired` starts a scope over, but not twice in a row. Older mail that cannot be had keeps
  neither new mail of the same mailbox waiting nor anything else.
* **Changes of the user** rest alone (`plan/operations.rs`), are tried for about five minutes, and are then taken
  back with `ActionFailed`. What has not failed before goes first, so nothing waits behind a change that does not
  work, unless it is about the same message. Only if three in a row fail at their first attempt does the whole
  queue pause, for up to 5 min. What the server merely puts off (`RateLimited`) is not taken back. Attempts that
  were interrupted by a sleep, or for which there was no server, do not count, and another click is no reason to
  try sooner.
* **Changes that cannot be sent.** The server may have given a message a new address without telling, and only a sync
  can find it. If the mailbox cannot be read for five minutes although the server is there, what waits for it is
  taken back, too (`Store::give_up_waiting`), and as long as that lasts, further changes of such messages at once.
  After a sleep, and when the user asks for news, they wait for one more attempt first. In a mailbox that is not kept
  here and that no sync reads, the worker looks for the newest messages instead. What does not turn up there is not
  waited for (`Store::looked_into`).
* **A folder that is gone.** If another device deletes a folder, or makes it anew, changes that were to file something
  in it can no longer be carried out. The messages stay where they are, and the user hears of it as of any other
  change that failed (`Reconciled::refused`).
* **Texts.** If the connection is lost while a batch of them is on its way, each is tried alone, once. The one with
  which it happens again is left out for 1 h, 4 h, and then a day at a time. One that was not found is tried
  again as soon as its message has another address.
* **All of it together.** Five connections lost within five minutes are enough. After that, whatever has failed
  before and is not urgent has to wait.

The user hears nothing of the first loss. From the second in a row, or at once if the answer was clear, lists say
that something is missing (`CoverageChanged` with the error), and if it is the inbox, so does the status of the account.
Until then, and as long as there is a connection, they say that the rest is on its way (`Account::is_filling`).

After a sleep, or with another network, nobody is to blame. Whoever waits for an answer gets it within 10 s or not
at all, the worker starts over with new connections, and until the network is there the attempts follow quickly.

Often nobody tells us about that, and a connection just does not answer any more. So whenever it matters whether the
server is there, it has 4 s to say so, and then *all* connections are replaced (`Worker::reconnect`): with HTTP the others
are as dead as the one that was tried. If the user waits for an answer, as for a new folder, a silence of 15 s has the
same effect as waking up (`Account::promptly`).

`account/tests/chaos.rs` lets both sides change at random with a server that has such a sore spot, and
demands that everything else arrives and that we do not sign in too often: `SEEDS=300 cargo test -p pr-engine
both_sides_agree` for many of them, `SEED=17 SEEDS=1 JOURNAL=1 … -- --nocapture` to look at one.

### Taking in

`SyncContext::commit` turns a `SyncBatch` into what the store wants: headers and content are parsed in
`compute`, the tab is chosen, the sender's authentication is judged. Then, in this order: `apply_batch`,
`arrivals::process` for what is new, `tell`. So a message appears where the rules put it, and never jumps.

A batch may come without a state. If the state that covers it never follows, everything comes again, and that makes
no difference: a message is recognised by its address, and it is new only once.

### Texts

`Account::texts(ids, priority)` makes sure that the texts of messages are in the store. Requests for the
same message share one download. If the address turns out to be stale, the scope is synced and the new
address tried once; if there is no scope for its mailbox alone, the address is looked up in the store after the
next sync. Without a connection it fails with `Network`, and the worker fetches the text as soon as it can and sends
`BodyReady`. Whoever holds the turn, as the rules do for new mail, uses `texts_within_turn`. It does not sync, and
gives up with `Timeout` after 700 ms: if the server allows only one connection, the holder of the turn has it, and
the text can only come after the turn.

## Reading

`Decoded` is a message the way a reader gets it: parts, text, HTML and invitation after decryption, with
the verdict about signature and encryption. `reading::decoded(message_id)` makes it, waits for a download
if necessary, and keeps the last few in memory. Rendering, attachments, quoting, forwarding, printing
and answering invitations all start from it, so there is one place that decides what is trustworthy.

Attachments of encrypted messages exist only in `Decoded` and are decrypted again on demand. They are
never written to the store in clear, encrypted as it is: what the sender protected stays protected if
the user's key is removed.

The one thing that is written down is the subject inside, because without it lists would show nothing but
`[...]` for most encrypted conversations. It has a place of its own (`StoredMessage::inner_subject`) that only
lists and the search read. Answers, drafts, files, filters and everything on its way to a server have the outer
one, and notifications say "Encrypted message", since many systems keep what they have shown in clear.
`reading/sealed.rs` finds out what the conversations on the screen are about that nobody has opened yet, and
forgets all of it when a private key is deleted.

## Writing

A draft is saved in the store at once. A copy goes to the server 5 s after the last change, and every
30 s while somebody keeps typing, through the operation queue (`RemoteOp::Append` with `replace`). Saving the
draft takes back a version that is still in the queue, so as long as one has not arrived, the next follows after
5 s. Every version is a whole message, so one with large files waits until the versions of the draft take no more
than 100 KB/s on average, or ten minutes. When the program ends, what still waits is queued; what is not ready
after 0.8 s follows at the next start.

`writing::secrets` decides what may be seen from the outside, for sending and for these copies alike: not the
quote of an encrypted message, nor passages of it in the text, its subject, or its files. A copy that nobody else
may read is encrypted to the user's own key, or not made if there is none.

If another device deletes or replaces the copy, the draft leaves Drafts here, too. If the message that became of
it is in Drafts or Sent, or gets there within 30 s, in which the server is asked for it, the draft is deleted. If
not, nobody can tell whether the user or the server has done away with it, so it goes to the trash, on this device
only. "Edit as new" takes it out of there with everything that belongs to it, and after 30 days it is deleted. It
stays in Drafts if there is something newer here, or if several disappear at once, because then the server has lost
them.

A draft of another device is only looked at until it is saved for the first time. Until then `drafts.discard` gives
back the files that were copied for the window, and leaves the draft on the server alone.

Many servers send a draft by moving it to Sent under the id it had. So a copy is deleted only as long as it still is a
draft, in this mailbox and at the revision we know (`RemoteOp::DeleteDrafts`, and `replace` of `Append`). What has
become something else stays, and nobody tries again without that condition.

`writing::build` makes the final message from a draft: HTML and text, pictures, signature, encryption.
`outbox` stores one `Copy { envelope, message }` per ciphertext before `compose.send` returns, and one
task sends what is due. A copy is marked as being sent, durably, before the first byte goes out; one
that is still marked when the store is opened is `Uncertain`. When the session ends, a message that is on its
way gets 5 s to arrive; then its connection is cut.

Messages the app writes by itself, answers to invitations, read receipts, unsubscribing and rules that
forward, go through `outbox::post(Letter)`: the same path without undo period.

While a server cannot be reached or does not let us in, no message is tried. The server is asked at growing
distances instead (`MailSubmitter::verify`), and what waits goes out as soon as it answers, one message at a time
for each account. A message that fails although the server is there has waiting times of its own, each longer
than the last, and is given up after two days. That is so as well if the server names a time, because it can mean
one recipient: many servers turn away for five minutes whom they have not seen before. The user is told once per
message and reason, and only if there is something for them to do.

If the account gets another server, `outbox::forget_server` drops what was learned about the old one. When the
program ends, `app.prepare_quit` also names what is planned for later: nobody sends it while the program does not
run.

After sending, the related message gets `ANSWERED` or `FORWARDED`, the recipients rise in the contacts, and
the copy for Sent is settled. If the server saves it, the scope of Sent is synced after 2, 10 and 60 s, and only
if the copy has not come after 10 minutes we upload it. If it does not, ours is uploaded at once. If nobody knows,
the first message shows it: we look into Sent after 2 and 10 s before we upload, and remember the answer for the
account. Only a sync of Sent that began after the last look proves that there is no copy. The answer can turn out
to be wrong, or not be true any more: it is forgotten when an expected copy does not come, and reversed when there
are two copies of a message after ours was uploaded, which is looked at before the next one. What a JMAP server
files does not name hidden recipients, so our copy takes the place of that one.

A message bears the date for which it was planned. If the user sends it earlier than that, it is taken back and
made anew with the right date and a new number in the outbox. That is written down before it is taken back, and
the next start goes on with it if the program has ended in between.

## Search on servers

`threads.list` with `View::Search` answers from the index at once with `Coverage::Loading` and starts one
task per account and query: `search`, `fetch_messages` for what the store does not have, then the store is
given the hits, which are remembered for this query, because a server can find words in texts that are
not here. One that does not know OR is asked for one thing after the other. `CoverageChanged` ends it, also if
nothing was found. Paging and re-reading the same query within ten minutes do not ask again, unless something new
has come into the account; the end of the list asks for older ones. A newer query ends the task of the older one,
and a question that fails is asked again while somebody looks at the list.

Opening a mailbox that is not kept here works the same way, with `RemoteQuery::mailbox` alone, and again when it
is opened a minute later, because nobody tells us what happens there. Messages that are known already get the marks
they have on the server now. One that the server does not list although its answer covers that time is asked for
by its address, and disappears here if it does not exist there any more.

## Filters on servers

An account can have a server that applies filters to new mail (`AccountConfig::sieve`, ManageSieve). For IMAP the
search for settings finds it; next to JMAP and POP3 `filters/find.rs` looks for one while the account is added. The
filters are in three places then: here, on that server, and on other computers with the same account. `filters/`
keeps them equal. How it does so is explained there, in the comments of its files; this is what others have to know.

* **Everything is judged here, too**, as if there was no such server. For new mail `arrivals` then leaves out what
  the server has done (`filters::leave_out_what_is_done`), because the user may have changed it since. Mail that the
  server has put into a folder or into Junk is not new in the inbox, so `filters::sort` does the rest for it.
  Every sync tells that task what it brings (`filters::{syncs, synced}`): whatever comes with the first one of a
  mailbox is old mail.
  A filter that a server cannot decide exactly, and an action it does not have, stay here without any further ado.
* **Forwarding happens once.** Whoever is about to forward something for a filter asks `filters::is_ours` first. In
  accounts with such a server the flag `FORWARDED` on a message belongs to the script, so for them no filter
  sets it here (`filters::leaves_receipts`). If no script that is known here explains it, the server is asked. If
  that cannot be reached, the message counts as forwarded.
* **Changes.** Whoever changes filters holds `filters::Memory::books` for as long as the change takes, calls
  `filters::watch` before letting go of them, or the first filter would miss mail that arrives right then, and
  `filters::changed` afterwards. `rules::{save, delete, reorder}` do so. After something a script depends on has
  changed, call `filters::account_changed`: mailboxes, addresses, what the server can do. Whoever deletes a mailbox
  waits for `filters::let_go` before, and whoever gives it another name or place holds `filters::moves` meanwhile.
  Otherwise the server files mail into a folder that is about to be gone, or creates the old one again. Filters on
  this computer put nothing into a mailbox that is being deleted either (`mailboxes::doomed`).
* **One task per account** talks to that server: a second after the last change, once a day, when somebody opens the
  list of filters, and when a message looks as if the script was not applied. A server for filters that does not
  answer is no trouble of the account, so nobody calls `Account::heard`. The list of filters says what the matter
  is (`Rule::server_note`), and `SettingsChanged` that it says something else now.
* **The script** has every filter as the user wrote it (`shared.rs`), and one entry that is no filter (`note::Marker`)
  with a version, with the names of the last 200 scripts, so that a computer that was away for long does not bring
  back what was deleted, and with what earlier scripts have forwarded. All rules of the script are made from that again,
  here and on every other computer. If the format changes in a way that older programs would misunderstand, raise
  `note::VERSION`: they leave such a script alone.
* **Trust.** A filter from a server is checked like one from the interface (`rules::examine`) and applies to this
  account only. Nothing is ever forwarded from here because a server said so. The server itself does it, though, so
  the list of filters points out every forward to an address that nobody has entered on this computer.
* **Automatic replies** are up to the provider, and to the script if that has none. A computer that uses the account
  in another way may have set one in the script even if the provider has its own, so `accounts.vacation` shows that
  one, too, and `accounts.set_vacation` ends it. One in the script is for all
  addresses of the account, so whoever changes those calls `filters::addresses_changed`. Stalwart makes a script of
  its own out of a reply that is set over JMAP, and uses it in place of ours. So `accounts.set_vacation` ends only
  when ours is in use again (`filters::reply_was_set`).

`filters/tests/real/` lets computers with real servers and real mail do all of this, and `filters/tests/meaning/`
compares what queries mean here and there. `PR_ROUNDS=50 cargo test -p pr-engine filters::tests::meaning` looks further
than usual. `filters/tests/forwarding.rs` plays histories in memory, with programs that end at the wrong moment;
`PR_SEEDS=2000` plays that many.

# The engine and the store

Every function of `Store` says what it does. This chapter says in which order they are called, and who does what if
one of them fails. The rules behind that are in `docs/ARCHITECTURE.md` under "Server truth and local intent".

**Opening**
* `Store::open` fails with a kind that says what to do: `Crypto` if the key does not fit, `Conflict` if another
  process uses the data, `Unsupported` if a newer version wrote it, `Storage` if the disk does not cooperate or the
  data is damaged. `pr_store::is_damage` tells these two apart, here and for every later error, and only damage is a
  reason to offer starting over.
* `Store::erase` deletes what the store has ever written into a folder and nothing else, whether it can be opened or
  not, but not while another process uses it. `Store::exists` says whether there is a database, readable or not. Only
  if there is none may a new key be made.
* `catch_up` until it returns `None`, after opening and after `set_settings`. It finishes what was interrupted and groups
  conversations anew. Everything works before that, too.

**A sync**
* `begin_sync` before the provider is asked, `apply_batch` for each batch, and `end_sync` only if the provider has
  returned without an error. What it reports counts as read at the beginning, so what the user has done since then
  stays, and no operation of the account is carried out in between (the turn). `more` is handed on as it is. The same
  goes for `begin_backfill` and `end_backfill`.
* After `StateExpired`: `reset_scope`, and the next sync starts from nothing.
* What has disappeared from one mailbox may be in another by now, so the store forgets it only when all of them have
  been looked at since. It has to hear of those without changes, too: `scopes_unchanged`, with the time when the server
  was asked. The list of mailboxes counts as well, so `reconcile_mailboxes` is called for every list, even if it is the
  same as before.
* `reconcile_mailboxes` deletes nothing. It names what is missing, and `remove_mailbox` follows when the engine is sure
  of it. After that, and whenever something is kept that was not, or the other way round: `scopes` of the provider,
  then `set_scopes`.
* What no scope covers, because it is in a mailbox that is not kept or a search has found it: `begin_look` before the server
  is asked for the messages, `add_found` with its answer. This needs no turn. What an operation or a sync says in the
  meantime is newer, and stays. `unlisted` says what the server should have named as well, and `not_there` what it does
  not have when it is asked for it.

**Changes of the user**
* After `next_operation` either `complete` or `fail`, once, and before the next sync. Without an answer the same
  operation is handed out again with `retry`, because it may have been carried out.
* `fail` decides by the kind of the error whether to take the change back. So an error that is about the
  account must not look like one about the change, and one that comes each time the same change is tried must
  (`Worker::for_the_store`).
* `Answer::rest`: something of it is to be tried again after that time. If others should not wait for it, ask with
  `next_operation_except`. `Answer::refused` has what was taken back, by action, for `ActionFailed`.
* If there is nothing to do, `sync_first` names the mailboxes that have to say something first. One that no scope
  covers is looked into as above, and `looked_into` says that this was done. If one cannot be read for some minutes
  although the server is there, `give_up_waiting`.
* An action for more than 500 conversations is done in portions. `Acted::error` says that a later one has failed. The
  engine passes it on with the undo for what was done (`ActionRes::error`), so that the user can decide.
* `apply_batch` says whether something new has come. Then, and once at the start, `arrivals` until it is empty, and for
  each of them `settle_arrivals`, which carries out what the filters want and takes the mark away in one transaction. If
  the program ends before that, they come again; after a day they are not news any more.

**Searching**
* `matching` is for filters. It fails with `Invalid` if the query names a label or a folder that does not exist, because
  the opposite of nothing is everything: a filter "without the label x" would apply to all mail once x is gone.
  `matching_search` is for what the user is looking for. It leaves out what it does not know, as `search` does.

**Files**
* A `StoredFile` can be read as long as somebody holds it, even if its message has another one by now, or has been
  deleted.

**At leisure**
* `tidy` in small steps while nothing else happens, for as long as it says that there is more. What is deleted there is
  not visible any more, except in the list of a mailbox that is not kept.
* If `needs_check` is true, the program has ended without closing the store, and nobody has made sure since that
  everything is in order. Then `verify_step` until it returns `None`, before tidying up. What follows from the
  messages (summaries, lists, counters) is put right at once, and `changes` is for the interface. An index for
  searching that is wrong is emptied, so `catch_up` comes once more. The rest cannot be mended: it goes to the log and
  into `Diagnostics::problems`, and the next start looks again. None of it says anything about the mail.
* A page of the database that cannot be read harms only what is on it. Whoever needs that gets an error for which
  `is_damage` is true, everything else goes on.
* `trim` gives back the memory of page caches.
