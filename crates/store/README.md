# pr-store

Everything Postrider keeps on the device: a SQLCipher database (`mail.db`) and a folder of encrypted files.
The rules it follows are in `docs/ARCHITECTURE.md`, "Server truth and local intent". This file is for those
who change the crate.

## Where things are

| Module | What it does |
|---|---|
| `db` | Opening, keys, the writer thread, two readers, grouping of commits, closing |
| `schema` | Tables and migrations. Start reading here |
| `work` | `Work`, one write transaction; `Boxes`, what is known about accounts and mailboxes; `Changes` for the UI |
| `rows` | Rows of messages: finding, making, continuing, losing and deleting them |
| `sync` | Scopes, batches from the server, new mail |
| `overlay` | What the user sees = what the server has + what is queued. Pure functions |
| `queue` | Operations: queueing, coalescing, handing out, answers |
| `actions` | What a click means for each message, undo, snooze, arrivals |
| `threads` | Which conversation a message belongs to |
| `summary` | `thread`, `thread_mailbox` and `list_count`, made from the messages |
| `lists` | Pages of lists, conversations, coverage |
| `words` | What a word is. The index, queries and names of people are cut and folded by the same rules |
| `query` | The search language: reading it, and what of it a server can be asked |
| `search` | The index, and what is answered from it: searches, filters, suggestions |
| `drafts` | Messages being written: saving, their files, their copy on the server, throwing away |
| `outbox` | Messages on their way out: copies, sending at most once, taking back, filing in Sent |
| `mailboxes`, `accounts`, `settings` | As the names say |
| `content`, `files`, `local` | Texts, attachments, raw messages, encrypted files; messages written here, drop boxes |
| `upkeep` | Whatever was left for later, cleaning up |
| `checkup` | Whether everything fits together, in small steps, and mending what follows from something else |

## What is always true

`checkup::inconsistencies` looks for most of this in the tests, `Store::verify_step` on a user's device, after an end
that was not clean. A comparison that finds mistakes goes into `checkup::COMPARISONS`.

1. A row of `message` is deleted only by the user, together with its account, after a deletion the server
   has confirmed, by `forget_lost` ten minutes after it disappeared and everything else was looked at, or by
   `forget_unneeded` if it is only in mailboxes that are not kept here and the user has done nothing with it. All
   of these go through `Work::purge`. Rows that only show a draft or an entry of the outbox go with what they show:
   the text the user wrote is in `draft` and does not depend on them.
2. `message.flags` and bit 1 of `message_mailbox.state` are what the user sees; `remote_flags` and bit 0 are
   what the server has. The first follow from the second and `op`: call `stale(message)` after changing any
   of them, and `Work::overlay` recomputes it before the transaction ends. Never write them yourself.
3. `thread`, `thread_mailbox` and `list_count` follow from the messages. Call `touch(thread)`; `Work::flush`
   recomputes the conversation from scratch and writes the difference.
4. An operation is marked (`busy`, `sent`) in a committed transaction before it is handed out. If the server did
   not find the message, or an answer was lost, `op.hold` keeps the next attempt back until a sync has told where
   the message is.
5. A batch and its state are one transaction.
6. A file belongs to a row of `file_ref`, or somebody is reading it (`StoredFile`), or it is deleted. `Work::attach`
   and `detach` see to that.
7. A letter that the program has written itself (`Outgoing::keep: false`) is in no conversation as long as the user need
   not do anything about it (`traits::SILENT`).

Time is told by two clocks: `now` in seconds, for people, and `tick`, which only grows, for the order of
things. "Began later" always means ticks.

## Scopes

`sync_scope.mailboxes` says which mailboxes a sync covers. A message that a completed sync should have found
there and has not is lost. So a mailbox belongs to at most one scope, and to the one that mentioned it from
that moment (`join_scope`). A new mailbox means that something may have been missed, so the scope is read
from the start again, unless we have just made it ourselves (`mailbox.made`).

Some mail is in no scope: what is in a mailbox that is not kept here, and what a search on the server has found
(`traits::FOUND`). It comes with `add_found`, and since no sync will ever speak of it, `begin_look` notes the time before
the server is asked: what is known by then and is not in the answer is not there any more. `looked_into` says that such
a mailbox was looked at, for operations that wait for news from it.

## Damage

SQLCipher checks every page. After the first one that does not fit, a connection refuses all others as well, so the
writer and the readers open theirs again (`db::replace`). That way a broken page only harms those who need what is on it.
Summaries, lists, counters and the index for searching can be made again and are; the rest is reported.

## Adding a method

    impl Store {
        pub async fn star_all(&self, account: AccountId) -> Result<Changes> {
            self.write(Lane::Urgent, Commit::Grouped, move |w| {
                for m in ids(w.conn, account)? {
                    w.conn.prepare_cached("UPDATE …")?.execute([m])?;
                    w.stale(m);
                }
                w.take_changes()
            })
            .await
        }
    }

* `Lane::Urgent` is for what somebody is waiting for. An urgent job overtakes others, so long work has to be
  cut into portions (`portion(500)`, which is 3 in tests).
* `Commit::Grouped` shares a commit with others. `Durable` waits for the disk: outbox, drafts, accounts,
  secrets and whatever is deleted on a server afterwards. `Alone` is for large portions.
* An error undoes everything the closure did, and nothing else.
* Reading: `self.read(lane, move |c| …)`. The connection is read-only and sees one state throughout.
* Return `Changes`, or nobody will know. Whoever merges several of them uses `merge`.
* Every value from outside is bounded before it is stored: `text::one_line`, `text::clip`.

## Adding a table

Put `CREATE TABLE … STRICT` into a constant in your module and append it to `schema::MIGRATIONS`. Once a
version has been released, append a migration and never change an old one. Data of an account has to go in
`accounts::finish_removal`; a test compares all tables before and after. Data of a message goes in
`Work::purge` and follows it in `Work::take_over`, where the row of a message that has turned up again takes
the place of its duplicate.

Every question is answered from an index. Do not run `ANALYZE` or `PRAGMA optimize`: a store that was closed
while it was small would keep the statistics of a small one, and `tests/plans.rs` proves its plans without any.

The index for searching needs no calls. Triggers note which messages a transaction has changed, and
`search::settle` looks at them before the commit. A new column of `message` that a search depends on has to be
named in the triggers of `search/index.rs`. Whoever changes what is indexed, or how words are cut, raises
`search::index::VERSION` or `words::VERSION`: every index is then made again in the background.

## Tests

* `tests/`: scenarios. A `Desk` is an account on a server that exists only as what the test says about it;
  `SHAPES` are the three ways servers organise mail. The clock stands still at `NOW` until
  `Store::advance_clock`.
* `model/`: a server, other programs, a user and an engine that makes every mistake it is allowed to make,
  at random. After each step the store has to show something that is possible.
  `PR_STORE_SEEDS=5000 cargo test -p pr-store the_store_agrees` runs more of them, `PR_STORE_SEEDS=100..200`
  others, and `PR_STORE_SEED=17` repeats one and tells its story. `what_is_not_kept_does_not_get_in_the_way` is the
  same with a user who switches mailboxes off and on, and an engine that lets a change rest or gives up waiting.
  `model/writer.rs` does the same for drafts and the outbox, with a sender that can fail, be in doubt or be
  killed: `PR_STORE_SEEDS=1000 cargo test -p pr-store nothing_that_was_written`.
* `tests/plans.rs` runs all other tests once more, notes every statement and fails if one of them reads a
  large table from end to end. Statements that only a test asks say `/* test */`.
* `tests/crash.rs` kills a process that is writing.
* `cargo run -p pr-store --profile bench-fast --example bench` measures time and memory with 100 000 messages.
