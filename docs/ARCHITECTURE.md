# Architecture

Postrider is a desktop mail client: a Rust core that syncs, stores, encrypts and sends mail, and a
small Svelte interface shown in the operating system's own webview through Tauri.

This document is the contract. Types live in `crates/types`; what the types cannot say is here.

## Goals, in order

1. **Never lose or corrupt mail, never send twice, never send to the wrong place.**
2. **Private by default.** Nothing leaves the device except to the user's own servers and, when the
   user acts, to places they chose.
3. **Instant.** Every action shows its result in the next frame. New mail appears within a second.
4. **Light.** Memory does not grow with mailbox size.
5. **Familiar.** Someone who knows a modern web mailer needs no introduction.

## Layout

```
crates/types      vocabulary, provider traits, typed RPC surface           no I/O
crates/net        TLS dialing, SASL, buffered protocol I/O, HTTP client
crates/mime       parse, sanitise, render, build messages; invitations
crates/crypto     vault, OpenPGP, S/MIME
crates/store      encrypted SQLite, threads, search, operation queue, blobs
crates/imap pop3 smtp sieve jmap graph ews caldav   one protocol family each
crates/discover   server settings from an address; OAuth
crates/engine     account workers, queue, outbox, rules, snooze; implements `types::api::Api`
apps/desktop      Tauri shell: window, tray, notifications, keychain, resource protocol
apps/bridge       development only: the engine behind HTTP/WebSocket on loopback, for UI tests
ui                Svelte 5 + TypeScript
testbed           real Dovecot, Postfix and Stalwart servers and a mail generator
```

Dependencies point downwards only: `types ← net ← protocols ← engine ← apps`. `mime`, `crypto` and
`store` depend on `types` alone. Protocol crates know nothing about the store, the store knows
nothing about protocols, and only the engine sees both.

```
 UI ── rpc(method, params) ──► engine ──► store          local result, returned at once
 UI ◄──────── events ───────── engine ◄── store changes
                               engine ──► queue ──► provider ──► server       follows later
                               engine ◄── watch/sync ◄── provider ◄── server
```

## Server truth and local intent

This is the core idea of the store, and what makes the app feel instant without ever lying.

* For every message the store keeps what the **server** last said (`remote_flags`, memberships in
  state *synced*) and, separately, what the **user** did that the server has not confirmed
  (queued operations; memberships in state *adding* or *removing*).
* What the UI sees is truth overlaid with intent. It is recomputed whenever either side changes.
* Sync writes only truth. It can therefore never undo a click the server has not heard about yet.
* Not every server knows every flag. `RemoteFlags::known` says which bits are its business; for the
  others our own value is the truth.
* When an operation succeeds, its effect becomes truth and the intent is dropped. When it fails for
  good, the intent is dropped, the old truth shows again, and `ActionFailed` says why.

### Rows outlive addresses

On most servers a moved message gets a new address. A move made on another device therefore arrives as
a removal in one scope and an unknown message in another, in either order. Everything tied to the local
id has to survive that: queued operations, snooze, mute, category, text, an open conversation.

1. `Remove`, `RetainUids`, `RetainIds` and `ResetMailbox` take away an address, never a row. The row
   keeps its id, text, local state and queued operations.
2. A row without an address is either *waiting*, because we moved it or its mailbox was reset, and
   stays visible where it is; or *detached*, and in no list. A waiting row becomes detached when a sync
   of its mailbox that began later has completed; after a reset, when backfill reports `done`. A sync
   that reports `more` goes on with the next call: it began with the first one, and is complete after
   the last.
3. An `Upsert` with an unknown `ref` continues a row waiting in that mailbox, else a detached one, and
   only then makes a new row. The same message means: equal `global_id`; else equal Message-ID, From,
   Date and Subject; without a Message-ID also equal `received_at` and size. Among several, equal size
   wins, and one whose `global_id` is another comes last: a mailbox restored from a backup has new ones.
   If the size differs, the stored text is dropped. Each row is used once. The copy of a draft that
   went away and is there again with another size is what another program has made of it: some keep
   the date and the Message-ID. For the draft here that is a version from elsewhere.
4. The arrival may be seen before the departure. For that moment there are two rows. When a row is
   detached, an equal row that was made after the last sync that still saw the first one is the same
   message, unless it has another `global_id`; one that was there before is a copy. When a move of ours
   worked without telling us the new address, so is an equal row that appeared in the target after the
   move was first sent. The older row survives and takes the address.
5. A detached row is deleted, with its operations, once it has been looked for everywhere: every scope
   is covered to the end and has completed a sync that began at least ten minutes after the row was
   detached, and the list of mailboxes has been compared as late as that. That `changed` does not name a
   scope is as good as a sync, if the store is told (`Store::scopes_unchanged`). A scope that cannot be
   read keeps detached rows for 90 days at most.
6. What is only in mailboxes that are not kept on this device can be deleted here at any time, except
   while an operation is queued for it, or while its conversation is muted, snoozed or has a tab the
   user chose. If it comes back into one that is kept, it is a new row.

### Queued operations

* They go out in the order of the clicks and name local ids of messages and mailboxes, which are
  resolved when an operation is sent. One whose message has no address waits with its row and lets
  others pass. It is dropped if a later one on the same flag, or a later move, has been carried out.
  When nothing else is left, the store names the mailboxes to be synced for those that wait. Where no
  scope covers one, because it is not kept here, a look at its newest messages takes the place of the
  sync (`Store::add_found`, then `Store::looked_into`).
* An operation is marked as tried, durably, before it is handed to `apply`. The mark is what `retry`
  says the next time.
* An action records per message which flags and mailboxes it changed, and undo restores exactly those.
  It deletes operations that were never tried and queues the inverse behind the others.
* One call carries at most 500 messages, and the outcome counts per message. `failed`: tried again or
  reported, by `ErrorKind`. `missing`: the end of a delete or a move that was tried before; any other
  operation stays with its row until that has a new address or is deleted.
* A refusal says that nothing was done by this attempt. If there was one before whose answer was lost,
  that may have worked, so the operation waits for a sync that tells, and is then tried once more. Only
  if that is refused as well, the change is taken back.
* One that the server puts off (`RateLimited`) rests by itself, with whatever is behind it for the same
  messages. If a mailbox cannot be read for some minutes although the server is there, what waits for news
  from it is taken back, and the user is told (`Store::give_up_waiting`).
* `ActionFailed` is about a click. A refusal of what a rule or an undo wanted, or of something the user
  has taken back meanwhile, changes the lists and says nothing.
* An append in doubt is settled before a newer version of the same draft is sent.

### Which copies are the same message

Message-ID and References are written by the sender, so they alone prove nothing. Two rows are copies
of one message, shown once, if

* their `global_id` is equal, or without one
* Message-ID, From, Date, Subject, size and `received_at` are all equal, as after a server-side copy,
  or
* one of them is the user's own in Sent, and the other has the same Message-ID and From: mail to
  oneself, or one's own post coming back from a mailing list. The own copy is the one shown.

Anything else is shown separately, even with the same Message-ID.

### Mailbox roles

Archive, Trash and so on are found in this order: the user's choice (`UpdateMailboxReq::role`),
SPECIAL-USE or the protocol's equivalent, well-known names in common languages (only folders at the top
or right below the inbox, never labels, and only roles that the server gives to nobody). An action whose role
nobody has creates the folder, and the store remembers for what: `CreateMailbox` tells no server that
the new folder is the archive. Deleting a mailbox first moves to Trash what is in no other mailbox;
`RemoteOp::DeleteMailbox` then refuses if anything is left.

Where a message can be in several mailboxes, archiving takes it out of the inbox. Only what would be nowhere
then goes to the mailbox with the role Archive; mail with a label is found there and in all mail. Moving it to
the inbox or into another mailbox takes it out of the archive again. Taking off a label is given up if others have meanwhile taken the message out of everything else,
because a message has to be somewhere.

Where mail is in folders, a label is a keyword on the message (`kw:`). There labels cannot be nested, and
renaming one puts the new keyword on every message that has the old one; the label stays the same one here,
with its colour and the filters that name it, also if a sync sees the new keyword first. The five of
Thunderbird keep the keywords that other programs know. Names of labels are compared without quotation
marks, because `label:"..."` cannot say them.

A mailbox that nobody has subscribed to is not shown, unless it has a role or was made or chosen here. One that
is subscribed to later is shown from then on.

### Files with mail

`mailboxes.export` writes one mbox file (mboxrd) per mailbox. In front of the headers of each message are the
notes that other programs understand: `Status` and `X-Status` for read, answered and starred, and
`X-Mozilla-Status` for Thunderbird. `mailboxes.import` takes such notes off again and changes nothing else, so
that signatures stay valid; only a message without a Message-ID gets one, because nobody could tell otherwise
whether it has arrived. It reads mbox files as nearly every program writes them, and `.eml` files; what is in a
file decides, not its name. What is in the mailbox already is not added again, so an import that was interrupted
is started again with the same files. Imported mail is on the server as well, and is never new.

Both can take hours, and wait for a connection that is lost. A server that asks for a pause gets it, up to two
hours: Stalwart takes 1,000 messages or 50 MB in an hour, and until that is over nothing can be sent from this
account over JMAP either. The events say why nothing moves (`waits`), and when it goes on.

## Invariants

Each of these has a test. Breaking one is a release blocker.

**Sync**
* S1 A batch and its sync state commit in one transaction. Killing the process at any moment and
  restarting converges to the same content as an uninterrupted run.
* S2 After sync, the store equals the server in all mailboxes that are kept on this device: same
  messages, flags and mailboxes. This holds for arbitrary interleavings of local actions and changes made
  elsewhere, in any order of scopes.
* S3 A move made elsewhere, a UIDVALIDITY change or an expired token loses neither local-only state
  (snooze, mute, category) nor queued operations of messages that reappear.
* S4 A message is never removed locally because of an error, a timeout or a partial response. Only
  an explicit statement by the server removes it.
* S5 Mail from a drop box (POP3) is removed from the server only when the raw message is safely on
  this disk, and never pruned here.

**Sending**
* O1 A message enters the outbox durably before `compose.send` returns.
* O2 It is sent at most once, unless the user retries one that is `Uncertain`.
* O3 Undo within the period guarantees that nothing was sent.
* O4 Bcc recipients never appear in what others receive: not in headers, and not as key ids or
  certificates in the encrypted part. With encryption, To and Cc share one copy and every Bcc
  recipient gets a copy of their own, encrypted to them and the sender and submitted separately. The
  outbox keeps envelope and state per copy, and O2 holds for each. The user's own copy in Sent names
  them, so `pr-mime` leaves `Bcc` and `Resent-Bcc` out of the header of every attached message
  (`message/rfc822`, `message/global`), whoever attaches it.
* O5 If encryption was requested, the message leaves encrypted to every recipient or not at all.
* O6 A draft is never overwritten or sent in a version the user has not seen: `rev` decides.

**Security**
* X1 Credentials are never sent over an unencrypted connection, except to loopback, nor to a server
  they were not entered for. OAuth tokens go only to the hosts of their provider.
* X2 A connection never falls back to a weaker mode than configured. STARTTLS that is missing or
  fails is an error, and so is a greeting that makes it impossible (IMAP `PREAUTH`). Before the
  handshake only the commands needed for the upgrade are sent. Data buffered before it is discarded
  with an error.
* X3 Opening a message causes no network request except to the account's server, until the user
  allows remote images. That includes certificates, revocation lists and keys.
* X4 No script, form, plugin or navigation from a message ever runs in the app.
* X5 Everything Postrider writes to disk is encrypted, except files the user opens or saves. The
  webview's own storage holds only ids and sizes.
* X6 Logs and errors contain no credentials, addresses, subjects or content. A server's own words go
  into `Error::detail`, which is shown but never logged.
* X7 Content decrypted from a message is never sent anywhere, including through remote images
  (EFAIL). Remote content stays blocked in encrypted messages, with no override. The one exception
  are attached files, which the user can see and forward readable after being asked.
* X8 Text that is going to be encrypted never reaches a server in clear. A draft with `encrypt`, or with
  text or files of an encrypted original in it, is uploaded encrypted to the user's own key or stays on this device; switching
  encryption on deletes a clear copy uploaded before. The copy in Sent is the encrypted message,
  encrypted to the sender as well. Decrypted text never goes into server search, Sieve or rules that
  forward.
* X9 A key that arrives by itself (Autocrypt, message, WKD, gossip) never takes the place of one that the
  user made, verified or imported, not even if an authority vouches for it. What is known about a key
  belongs to the pair of key and address: when it turned up for this address, how, and what the user
  decided. A key that arrives counts only for the address it was sent for, an imported or verified one for
  those it names at that moment. Order: own; verified by the user, or imported with an authority behind it;
  imported; then what arrived by itself: the first one that an authority vouches for, the first one that the
  owner or their provider sent, the first one that others spoke of. This order holds across OpenPGP and
  S/MIME together. Rejected, revoked and expired keys never encrypt. If the best one can no longer be used,
  and the user decided for it or an authority vouches for it, none that arrived by itself takes its place:
  the user decides. The exception is a renewed certificate: if the user never decided about the old one, the
  first other one that an authority vouches for takes over when the old one has expired, without a note. A
  different key that this order leaves unused is stored all the same, and `RecipientCheck::note` tells the
  user.

## Keys and storage

* A random 256-bit master key lives in the OS keychain. With a passphrase set, the keychain entry is
  removed and the key, wrapped with Argon2id (64 MiB, 3 passes) and XChaCha20-Poly1305, is the file
  `key` next to the database, so the folder can move to another computer. The raw key is never
  written to a file. Where there is no usable keychain, a passphrase is required before the first
  account is added.
* A master key is created only when there is no database. If there is one and its key cannot be
  read, the app says so, offers to try again, and changes nothing.
* Sub-keys come from HKDF-SHA256 with a purpose string: `db`, `files`, `secrets`, `urls`.
* The database is SQLCipher with the raw `db` key (no per-connection key stretching). The search
  index is inside it.
* Attachments and raw messages are files in `files/`, encrypted in 64 KiB chunks with
  XChaCha20-Poly1305 in a STREAM construction, so they can be written, read and seeked in constant
  memory. File names are random.
* Passwords, tokens and private keys are sealed with `secrets` and stored in the database.
* The data directory is 0700. Core dumps are switched off before the key is read.

```
<data folder>/key          only with a passphrase: the wrapped master key
<data folder>/store/       owned by pr-store, which creates, locks and erases it as a whole
    mail.db (-wal, -shm), lock
    files/                 attachments and raw messages
<opened_dir>/              copies of attachments the user has opened; emptied at start, lock and exit
```

**Locking** (`app.lock`, or after `auto_lock_minutes`, and if those are not 0 also together with the
screen, as far as the system tells) always closes the interface: every method but
`app.bootstrap`, `app.unlock` and `app.reset` answers `Locked`, the resource protocol answers 403, opened
attachments are deleted, notifications lose their content, and the UI reloads so that no text stays
in the webview. With `WhileLocked::Disconnect` the engine also stops its workers, closes the database
and wipes the keys, which is the state the app starts in when a passphrase is set.

## Store

(Who works on the store: `docs/ENGINE.md` lists what the engine needs from it.)

SQLite in WAL mode, `synchronous=NORMAL` for sync and `FULL` for the outbox, for drafts and before
mail is discarded from a drop box. One writer thread, two reader threads; page caches of 4 MiB and
2 MiB. Every list query is answered from an index.

* `message`: one row per message. On folder servers a copy in another folder is its own row; on
  multi-mailbox servers there is one row with several memberships.
* `message_mailbox`: membership with `uid` and state (synced, adding, removing).
* `thread_mailbox`: per mailbox and thread the newest date and counts, maintained with each change.
  This is what lists are read from: `(mailbox_id, last_date DESC)` and, for unified views,
  `(role, last_date DESC)`. Counts of the inbox tabs are maintained the same way.
* `fts`: contentless FTS5 over subject, people, body text and attachment names, `unicode61` with
  diacritics removed.
* Bodies are zstd-compressed.
* Drafts and outgoing messages belong to a conversation from their first save. A message handed to
  the outbox is a row like any other, with `Message::outbox` set, until its copy in Sent takes over
  the row. From the moment it has been sent, the list of Sent shows it as if the copy were there.

**Threads**: the server's thread id where there is one; otherwise References and In-Reply-To, then
subject plus participants within 30 days for replies that lost their headers. A message joins a
conversation it refers to. Two existing conversations are merged when a missing link arrives only if
their base subjects (RFC 5256, 2.1) are equal, because anybody can write a References header. The rule
about subjects is applied when a message arrives and never revised, so two devices that have received
the same mail in another order can group it differently.

With `Settings::conversations` off every message, together with its copies, is a conversation of its
own. Copies find each other when they arrive. Changing the setting regroups what is there, in steps that
survive a restart. Nothing outside the store has to know the difference.

**Snooze**: when the time comes the conversation returns to the inbox, unread, sorted by that moment
(`ThreadRow::returned_at`) and announced. Once it has been opened it stands where its newest message
puts it. A new message in it ends the snooze.

An action for everything in a list is about the messages that the list shows. What the user decides about
a conversation (snooze, mute, tab) counts even if it has left the list by then. An action on the open
conversation (`Target::Open`) is about the messages that were on the screen: an answer that has arrived
since, or that nobody has scrolled to, stays where it is and stays unread.

**Coverage**: every list says whether it is complete. An empty list with `Loading` or `Partial` is
not an empty mailbox. The store knows what is missing, and only the engine whether somebody is fetching
it. Opening a mailbox that is not kept here fetches its newest page.

### Search

One parser for the search box, filters and server-side search:

`from: to: cc: bcc: subject: label: in: is: has: filename: larger: smaller: size: after: before:
older: newer: older_than: newer_than: list: deliveredto: rfc822msgid: category:`, plus words,
`"phrases"`, `OR`, `-`, `( )` and `{ }`, with the meaning known from the web. Unknown operators are reported, not
ignored. Results come from the local index first; the engine then asks the server and adds what was
missing.

* A query that is not clear is still looked for with the rest of it, and `ThreadPage::query_error` says what was
  left out. It is not remembered among the searches, and no filter can be made of it.
* `in:trash` and `in:spam` make a list of what lies there: what can be done to it is what can be done in the
  mailbox itself, deleting for good included.
* Accents do not matter, and neither do short vowels in Arabic and Hebrew. Words of these two are also found with
  the article and the short words that are written together with them.
* Servers are asked in their own terms. Where they cannot say what is meant, `Coverage::Partial` stays.
* The last words that were searched for are suggested again, and can be forgotten one by one or all together.
  They are in the encrypted database, and nowhere else.

## Engine

(How it is divided: `docs/ENGINE.md`.)

Per account: one worker task that owns the provider, and one watch task. The worker takes, in this
order: interactive requests, queued operations, sync of changed scopes, body downloads for the
offline window, backfill. Long jobs are cut into chunks of well under a second, so nothing urgent
waits.

* Connections: one for push, one for interactive work, one for bulk work. The last two close after
  60 s without use.
* Reconnect with exponential backoff and jitter, 1 s to 5 min; at once when the network comes back
  or the computer wakes up.
* `sync`, `backfill` and `apply` of one account never overlap; reading may happen at any time. After a
  reconnect and at every poll the engine asks `changed` first, and syncs only what it names.
* **New mail** is a row that `sync` created, that is in the inbox and was received no earlier than a day
  before the previous completed sync of its scope. The first sync of a scope, backfill and a row that
  was continued make no new mail; a sync that had to start over after `StateExpired` is not the first.
  This is decided after the whole batch has been applied. A message that was on this device before and
  appears in the inbox was put there by somebody and is not new. If it cannot be recognised for certain,
  it is reported: once too often is better than never. One that the user has found on the server before
  the sync brought it is new, unless they have already done something with it. The transaction that
  creates the row marks it; the one that queues the effects of rules, category and notification takes the
  mark away. Marks left over from a crash are worked off at start.
* A new message of a muted conversation does not stay in the inbox. That includes the older ones that
  backfill finds.
* Rules, categories and notifications run on new mail before it is announced. The engine decides
  whether to notify and what it says (`AppEvent::Notify`), at most once per account and sync.
* The list of mailboxes is matched by `stable_id`, then by `remote_id`. A match by `stable_id` is a
  rename and keeps state and rows. A mailbox missing from the list is removed only when a sync of its
  scope says `NotFound` as well, or the next list agrees, and a keyword label (`kw:`) never. Keywords
  starting with `$` are not labels, except `$label1` to `$label5`, which are Thunderbird's tags.
* When a mailbox is added to a scope, or kept on this device again, `backfill` runs again for the whole
  scope: nobody else would tell what is in it. Not so for one that was made here, or that a sync has
  mentioned first, because the messages in it follow. For a scope with a single mailbox the state is
  deleted when it is switched off.
* When an account moves to another server (`Store::reset_account`), all addresses and states are void. Its
  mailboxes are found again by role, by `remote_id` or by path, and rows by rule 3.
* Drop boxes (POP3): S2 does not apply. The engine issues `Discard` itself when `keep_days` is over,
  carries out everything but `Delete` in the store alone, and never removes a mailbox because the
  server does not list it. A batch also ends at 4 MB of content; larger messages come without `content`
  and are streamed with `fetch_raw`. `keep_days` counts from the moment a message was safely on this
  device, not from its date. If the server gives its messages other ids (UIDL), they are recognised by
  Message-ID, From, Date, Subject and size; what differs in any of these comes a second time.
* Snooze and scheduled sending are local timers persisted in the store. Overdue ones fire at start.
* Before the app exits, `app.prepare_quit` ends undo periods and sends what is due. What remains is
  named to the user, who may stay.
* A message goes through one function per step (parse, sanitise, decrypt, verify) that catches
  panics. One that panicked is stored as unreadable, with its source available, and not tried again
  by the same version.

### Discovery

1. HTTPS with a valid certificate only. Plain HTTP is never used, not even for Autodiscover's
   redirect step.
2. No password or token is sent while discovering. Autodiscover is never asked at a parent domain.
3. Believed without asking: the built-in table, the ISP database entry for the domain, and files from
   hosts under the domain of the address. Names from SRV, MX, SPF, an Autodiscover CNAME or a redirect
   to another domain go into `Candidate::unverified_hosts`. So does a server elsewhere that would get a
   token because the domain's own file names it, and so do all servers for a domain that is only an
   ending (`x@co.uk`). Exception: an MX may select an entry of the built-in table.
4. The local part goes only to hosts under the domain of the address. The ISP database gets the
   domain alone.
5. `provider`, `hint` and `help_url` come from the built-in table only.
6. With a proxy (`NetContext::uses_proxy`) nothing goes around it, DNS lookups included: the SRV and
   MX steps are left out, and names are resolved by the proxy.

### OAuth

Authorization code with PKCE S256 and 128 random bits of `state`; `iss` is compared when the server
sends it (RFC 9207). Without a client id from the user, Postrider registers itself only with services
that promise to send it: a malicious one could otherwise lead the user to an honest provider's page and
collect the access. The listener binds 127.0.0.1 on a random port, knows one path and one flow, and
closes after the answer or after ten minutes. A request with the wrong path, Host or state gets 400
and changes nothing. The answer page is static and repeats nothing from the request. The host of a
`Custom` issuer is shown before the browser opens. After the exchange the signed-in address (ID token,
Graph `/me`, JMAP session) has to be the account's or one of its aliases; otherwise the flow fails
with `Invalid`, and `detail` names both. Where a provider does not say who has signed in, the mail
server compares the token with the address of the account. When an account is removed, the access is
given back, except at Google, where that would end the sign-ins on the user's other computers too.

### Certificates

Exceptions pin host, port and the exact certificate. `CertificateProblem::can_trust` says whether one
may be made: never for providers in the built-in table, and not for a server that had a valid
certificate before, unless it is the same public key and has only expired. No exceptions for OAuth,
discovery, WKD, Graph or pictures in messages.

The operating system checks certificates. Windows and macOS go online for that, to addresses that the
certificate names and around any proxy. So behind a proxy, and for addresses taken from messages,
`pr-net` checks there itself, with the authorities that the system trusts. A revoked certificate is
not noticed then, and on Linux it never is.

### Requests to addresses taken from messages

Pictures, unsubscribe links and WKD go through one client in `pr-net`: no cookies, credentials or
referrer, limits on size and time, no redirects for POST. It connects only to globally routable
addresses, checked after resolution, for numeric hosts and on every redirect: not to loopback,
private, link-local, unique-local, 100.64/10 or multicast addresses, also not inside IPv4-mapped and
NAT64 ones.

## Who wrote it

An `Authentication-Results` line counts only if its authserv-id is that of the account's own server.
For known providers the id comes from the table in `pr-discover`, `pr-mime` knows no names: some use one
id, some any host of a domain, Apple one for each check, and Microsoft none (there, and only there, a line
without one counts). Otherwise it is the id heading the topmost line in at least nine of ten inbox
messages, over at least 20 messages from 5 sender domains. Only the topmost such line is read. Where a
provider writes one for each check, all lines with its ids above the first of somebody else count
together, and a failure in any of them counts. `dmarc=bestguesspass` counts as
passed. Without such an id the verdict is empty, and the UI says "not checked", never "passed". The ids
of known providers are never learned for an account elsewhere: they are on top of its mail if that is
forwarded from there, and then anybody could put them there. A line that is too long or ends inside of a
quote or comment says nothing, and neither does the next one below it.

`dmarc` speaks about the address in From that the user sees. It is `Some(false)` if the server passed the
domain of somebody else, or if From names people in several domains. Words in From that are no address do
not count next to one: `PayPal, <x@evil.example>` is x@evil.example with the name PayPal.

Whatever depends on the sender needs an authenticated one:

* Allowed images and `RemoteImages::Contacts` never apply with `dmarc == Some(false)`, and need
  `Some(true)` where the server reports verdicts. "Contacts" are people the user saved or wrote to,
  not addresses collected from incoming mail.
* `Message::outgoing` and "me" need a From that is one of the user's identities, and a message that is
  in Sent, came from this outbox or passed DMARC.
* A read receipt goes out without asking only to a single address that equals Return-Path.

A signature is good only if the signer is the address in From and it covers everything shown;
otherwise it is `Mismatch`. It counts as the outermost layer or directly inside the encryption, and
encryption only as the outermost layer. An encrypted part further down, or an inline PGP block among
other text, is not decrypted in place; it is an attachment that opens on its own. Decrypted text is
released only after its integrity check has passed. The CBC modes that S/MIME still uses have no such
check: somebody could change the text without being noticed, but by X7 nothing is loaded because
of it, a link in such a message without a valid signature shows its address and asks before it is opened, and a
message without a valid signature never claims to be from anybody.

## Encryption without key management

Every message from an identity with `pgp_key` carries an `Autocrypt` header; S/MIME signatures carry
the certificate. A key is generated when the user first closes the lock, and the UI then asks to save
a backup. An Autocrypt header counts only with a single From equal to its `addr`, outside Junk,
without failed DMARC, and never with a date in the future. It is read when a message arrives,
and for mail that was in the mailbox before the account was added here, up to a year old, when somebody opens it.

## Rendering mail

`pr-mime` turns HTML into a safe fragment: an allow-list of elements, attributes and CSS properties;
no scripts, forms, frames, SVG, MathML, `position: fixed`, or external fonts and styles. `cid:`
images point to `{resource_base}/part/{message_id}/{part}`. Remote images are removed and counted or,
when allowed, rewritten to `{resource_base}/img/…` with an HMAC over message id and address, so that
the engine fetches them. The HMAC key is new at every start. Addresses under `{resource_base}` that
`pr-mime` did not write itself are removed.

**Every** HTML string the engine returns has been through this sanitiser: bodies, drafts and quotes
(also when read back from a server), signatures and templates. So has everything the UI sends back,
before it is stored or sent. The UI puts no other mail content into its own document.

The UI shows a message in `<iframe sandbox="allow-same-origin allow-popups">`, never with
`allow-scripts`, with `<base target="_blank">` and the policy `default-src 'none'; img-src
{resource_base} data:; style-src 'unsafe-inline'; form-action 'none'; base-uri 'none'`. Two
independent layers have to fail before anything runs. The frame inherits the policy of the app page,
which is

```
default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: {resource_base};
font-src 'self'; connect-src 'self' ipc: http://ipc.localhost; frame-src 'none'; form-action 'none'; base-uri 'none'
```

with `dangerousDisableAssetCspModification: ["style-src"]`, because the nonces Tauri adds would switch
`'unsafe-inline'` off and every message would lose its formatting.

Links in the fragment are numbered (`pr-link:<message>/<n>`) and listed next to it. Clicking one goes
through `app.open_url`, which compares the visible text with the destination. The frame never learns
a real address, because WebKit connects to the host of a clicked link before the app is asked
(measured with WebKitGTK 2.52: a connection for `http:`, none for `pr-link:`).

WebKit also never calls listeners that the app attaches inside such a frame. The shell therefore
answers every new-window request with "no"; a `pr-link:` address becomes `AppEvent::FollowLink`,
anything else is dropped. Navigation is allowed only to the app's own origin, `about:srcdoc` and
`about:blank`. The app takes the keyboard back whenever the frame receives it.

**mailto:** links give to, cc, bcc, subject and a plain-text body. Control characters are removed.
Everything else, `attach` included, is ignored, and nothing is sent without the user.

## Attachments

Whether something is dangerous is decided by the engine when it is opened, from the final extension,
the declared type and the first bytes. Names are reduced to one safe file name before they reach the
UI or the disk: no directories, control or bidi characters, no `:`, no trailing dots or spaces, no
Windows device names, at most 200 bytes.

Opened files are read-only copies in a private directory (`$XDG_RUNTIME_DIR` on Linux), so that an
editor asks where to save. They are removed on lock, exit and start; one that was changed nevertheless
is moved to Downloads. Saving never overwrites (` (1)` on collision). Neither is
executable, and both are marked as coming from the internet.

An attached message (`message/rfc822`, `message/global`, or a file whose name ends in `.eml`) goes to no
other program. `attachments.open` answers with an `AttachedMessage`, whose made-up id is good for its text and
its files until the program ends, and the UI shows it over the conversation. It passes through the same steps
as every message: keys, sanitiser, links. But whoever has attached it can have written anything into it, so
nothing is allowed because of a sender it names: no pictures from the web unless the user has asked for them or
for all pictures in Settings, no receipt, no answer
to an invitation, and the UI says that nobody has checked who wrote it. What came in an encrypted message stays
as private as that.

On sending, `{resource_base}/part/<id>/…` becomes an attached picture only if `<id>` is the message
being answered or forwarded, and `{resource_base}/draft/<id>/…` only for the draft itself.

## Between the UI and the shell

| | |
| --- | --- |
| `invoke('rpc', { method, params })` | `params` is a JSON string; the answer is JSON, an error is an `ApiError` |
| event `engine` | an `AppEvent` |
| `pick_files { title, multiple, extensions }`, `pick_folder { title }`, `pick_save { title, name }` | paths, or `[]` / `null` |
| event `files-dropped` | `{ paths, x, y }` |
| `user_active` | puts off automatic locking; sent for keys, clicks and scrolling, at most every 10 s |
| event `closing` | the window is about to close: the UI saves what is being typed and calls `window_close`; after 1.5 s it closes anyway, unless the UI has called `window_stay` |
| `window_stay` | the UI has to ask the user something, or waits for more than the disk: no limit any more, and the window comes to the front. A later `window_close` does what was asked for last, closing or quitting. Without effect at the end of the session |
| event `leaving` | the screen has been locked, and automatic locking is on: the UI stores what is being typed and calls `app.lock`; after 1.5 s the shell does so |
| event `copy-link` | `{ href }`, chosen from the context menu of a message: the UI, which knows the real address, answers with `copy_text { text }` |
| `window_renew` | after `Locked`, or when everything was erased: the page starts anew. On Linux in a new process, because the texts of messages can be read in the memory of the old one for minutes; elsewhere it is only loaded again |
| `set_badge { count }`, `window_close` | |
| `zoom { percent }` | shows everything in this size, from 50 to 200 percent, and in the next window as well. Answers with the size it has; without a number it only does that |
| `{resource_base}/part/{message_id}/{part}`, `/draft/{draft_id}/{attachment_id}`, `/img/…` | pictures only |

* The shell tells the engine about every path the user chose or dropped (`Engine::allow_path`, not
  reachable through `rpc`). Any other path in a request fails with `Permission`.
* Commands are declared in an app manifest and granted to the main window only.
* Events reach the page through `window.__postrider(name, json)`: Tauri's own `listen` would need the
  permissions of a plugin for the page.
* On Windows a webview either tells the paths of dropped files or lets HTML5 dragging work. Dragging
  conversations to labels matters more, so `files-dropped` does not exist there; dropped files arrive as
  `File` objects and take the way of pasted ones.
* The resource protocol serves pictures recognised by their first bytes (PNG, JPEG, GIF, WebP, AVIF,
  BMP); everything else, SVG included, is `application/octet-stream`. Every response carries
  `Content-Security-Policy: sandbox; default-src 'none'`, `X-Content-Type-Options: nosniff` and
  `Cache-Control: no-store`.
* The window is built without autofill.
* `Engine` and `Host` in `crates/engine` are all that a program around the engine needs: it passes calls
  to `dispatch`, events back, and serves `Engine::resource`.
* `apps/bridge` offers the same as `POST /rpc/{method}` and a WebSocket at `/events`. It binds to
  127.0.0.1, demands a random token per start, checks Host and Origin, and is not part of releases.

## Calendars

The same idea as for mail: the store keeps what the server last said and what the user wants, and the interface
sees one laid over the other. Everything works without a connection. The types are in
`crates/types/src/calendar.rs`.

**An event is a text.** Every event is stored as iCalendar, a series with its rule and its exceptions as one text and
one version, as CalDAV has it. `pr_mime::calendar` is the only code that reads or changes it. A change touches the lines
it is about; everything else, known to us or not, stays as it was. JMAP and Graph hand over and take an `EventData`
instead, and write only the difference to what the server had.

**Truth and intent.** A row has the text of the server with its version, and next to it the user's own if there is a
change that has not arrived. There is one change per event, not a list of them: what counts is how it is to look in the
end. It is sent with the version that it was made from (`If-Match`), so nothing that somebody else has written is ever
overwritten unseen.

* K1 A change is stored durably before the method returns, and is sent until the server has said yes or no.
* K2 If the server has another version, both changes are laid over the one they have in common, line by line. If they
  do not touch the same thing, the result is sent. If they do, both versions are kept, and the user chooses
  (`EventConflict`). Until then the user's own shows, and is not lost whatever comes from the server.
* K3 One that was changed elsewhere is not deleted by somebody who has not seen that. It comes back, with a word about it.
* K4 A refusal takes the change back, and `EventFailed` says which one and why.
* K5 An event is created under a name that is made before the first attempt, so that an answer that got lost does not
  make two of it.

**Repeating.** Only the part of a series that is on the screen is worked out, never stored. Each rule may take a bounded
number of steps, whatever it says, and a page has at most 5 000 events. Rules without a count skip what lies before
the range. Whole days are midnight UTC everywhere, as in invitations. Time zones are those of the IANA by name; one that
nobody knows is read from its `VTIMEZONE`.

**Where a password goes.** X1 holds here, too. The calendars of an account are looked for without signing in
(`/.well-known/caldav`, SRV records, the table of providers). If they are at the server of the mail, one click is enough.
If they are at another one, the interface names it and asks, even if it is in the table. A server may point
to others below its own domain, because it knows the password anyway, but nowhere else. Google and Microsoft want a
sign-in of their own for calendars. It is a second one, kept apart from that of the mail, asked for when somebody
wants to see calendars and not before. Google does not let a program in with an app password.

**Invitations** are answered by mail as before. An event that is in a calendar already, because the server has put it
there, gets the answer in that place; otherwise it is added to the calendar the user has chosen, once per `UID`. Servers that
answer by themselves (RFC 6638) are told that this has been done: `SCHEDULE-AGENT=CLIENT`, `sendResponse: false`.

**Looking for news**: every five minutes while somebody uses the interface, every fifteen otherwise, after each change,
and when the user asks. If the server has a version for a whole calendar (`getctag`), only those that differ are read.

**Reminders** come from the events themselves (`VALARM`). One that was due while the program did not run is given as long
as the event is not over. Those of hidden calendars are not.

## Budgets

Measured by `testbed/bench`, on an ordinary 4-core machine with 100 000 messages in the store.

| What | Budget |
| --- | --- |
| Core memory (engine process without webview), idle | 40 MB |
| Core memory during initial sync of 50 000 messages | 80 MB |
| List page of 100 conversations | 5 ms |
| Open a stored conversation | 10 ms |
| Search, common word | 50 ms |
| Any action, from click to stored | 10 ms |
| New mail, from delivery to event, local server | 100 ms |
| Reconnect with nothing changed, 50 folders | 2 round trips |
| Initial sync, local server | 3 000 messages/s |
| Core CPU, idle | 0.1 % |
| UI JavaScript loaded at start, compressed | 150 KB |

## Rules for code

* Edition 2024, `cargo clippy --all-targets` clean, `rustfmt` default style. No `unwrap`, `expect`,
  indexing or arithmetic that can panic on data from a server, a message or a file.
* Treat every byte from the network and every message as hostile: bound sizes, depth and counts. A
  stack overflow cannot be caught, so nesting is always bounded.
* Comments explain why. Public items say what a caller needs to know, in a sentence or two.
* Errors are `pr_types::Error` with an exact kind and a message a person can understand.
* `tracing` for logs: `debug` for protocol flow without content, `warn` for things to look into.
* Tests state behaviour in their names. Protocol crates are tested against the real servers in
  `testbed` as well as with recorded transcripts of servers we cannot run. Tests that need the
  testbed skip themselves with a message when `POSTRIDER_TESTBED` is not set.
* No feature without its error path, and no control in the UI that does nothing.
