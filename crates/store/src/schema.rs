//! Tables, and how a database of an older version becomes one of this version.

use crate::fault::Res;
use crate::{calendars, keys, people, rules, search, templates};
use rusqlite::{Connection, OptionalExtension, params};

/// Applied in order; `PRAGMA user_version` says how many a database has seen. Never change one that
/// has been released, append another.
const MIGRATIONS: &[&str] = &[
    V1,
    keys::TABLES,
    people::TABLES,
    rules::TABLES,
    templates::TABLES,
    search::TABLES,
    calendars::TABLES,
];

/// How a table is laid out follows from what is read together:
///
/// * `message` is what lists and summaries need, `message_detail` what opening a message needs,
///   `body` the text. Most messages are never opened, so the first must stay small.
/// * `thread` holds a ready-made summary of the conversation, so a page of a list costs one row per
///   line and not one per message.
/// * `thread_mailbox` is the index all lists are read from.
///
/// `ANALYZE` is never run. Without statistics SQLite answers a question in the same way everywhere,
/// so what `tests/plans.rs` proves is true for every user.
const V1: &str = r#"
CREATE TABLE meta(
  key TEXT PRIMARY KEY,
  value ANY
) STRICT, WITHOUT ROWID;

-- Accounts

CREATE TABLE account(
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  email TEXT NOT NULL,
  name TEXT NOT NULL,
  color TEXT NOT NULL,
  config TEXT NOT NULL,              -- JSON AccountConfig, contains no secrets
  caps TEXT NOT NULL,                -- JSON ProviderCaps
  enabled INTEGER NOT NULL DEFAULT 1,
  position INTEGER NOT NULL,
  removed INTEGER NOT NULL DEFAULT 0,-- 1: invisible, its data is being deleted
  listed_at INTEGER                  -- when the list of mailboxes was last compared. NULL: scopes have to be set first
) STRICT;

CREATE TABLE identity(
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  account_id INTEGER NOT NULL,
  name TEXT NOT NULL,
  email TEXT NOT NULL,
  reply_to TEXT,
  signature_html TEXT NOT NULL,
  is_default INTEGER NOT NULL,
  pgp_key TEXT,
  smime_cert TEXT,
  sign_by_default INTEGER NOT NULL,
  encrypt_when_possible INTEGER NOT NULL
) STRICT;
CREATE INDEX identity_account ON identity(account_id);

CREATE TABLE secret(
  account_id INTEGER NOT NULL,       -- 0: belongs to no account
  name TEXT NOT NULL,
  sealed BLOB NOT NULL,
  PRIMARY KEY(account_id, name)
) STRICT, WITHOUT ROWID;

-- Mailboxes and sync

CREATE TABLE mailbox(
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  account_id INTEGER NOT NULL,
  remote_id TEXT NOT NULL,           -- made up unless home = 0
  home INTEGER NOT NULL DEFAULT 0,   -- where it exists, see work.rs
  stable_id TEXT,                    -- survives renaming
  parent_id INTEGER,
  path TEXT NOT NULL,                -- JSON array of names, the last one is the mailbox's own
  role INTEGER,                      -- in effect, at most one mailbox per account and role; roles.rs
  remote_role INTEGER,               -- what the server says
  chosen_role INTEGER,               -- what the user says
  kind INTEGER NOT NULL,             -- 0 folder, 1 label
  color TEXT,                        -- chosen by the user
  remote_color TEXT,
  position INTEGER NOT NULL,
  hidden INTEGER NOT NULL DEFAULT 0,
  synced INTEGER NOT NULL DEFAULT 1, -- 0: its mail is not kept on this device
  sweep_to INTEGER,                  -- if so: what was seen in it last up to this tick has to go; NULL: nothing
  selectable INTEGER NOT NULL,
  subscribed INTEGER NOT NULL,
  can_rename INTEGER NOT NULL,
  can_delete INTEGER NOT NULL,
  uidvalidity INTEGER,               -- numbering that the uids of its messages belong to
  passed INTEGER NOT NULL DEFAULT 0, -- tick (see work.rs) at which its last completed sync began
  seen INTEGER NOT NULL DEFAULT 0,   -- the same for a sync that would have noticed every removal
  gone INTEGER NOT NULL DEFAULT 0,   -- 1: invisible, its messages are being taken out
  made INTEGER NOT NULL DEFAULT 0    -- 1: made here and part of no scope yet, so sync misses nothing in it
) STRICT;
CREATE UNIQUE INDEX mailbox_remote ON mailbox(account_id, remote_id);

CREATE TABLE sync_scope(
  account_id INTEGER NOT NULL,
  scope TEXT NOT NULL,
  mailboxes TEXT NOT NULL,           -- JSON array of local ids, ascending
  base INTEGER NOT NULL DEFAULT 0,   -- tick at which this state was started from nothing
  complete INTEGER NOT NULL DEFAULT 0, -- 1: nothing older is left to fetch
  running INTEGER,                   -- tick at which a sync began that takes several calls
  running_at INTEGER,                -- the same as a time
  began_at INTEGER,                  -- when the last completed sync began
  synced_at INTEGER,                 -- when it ended
  missed INTEGER NOT NULL DEFAULT 0, -- days on which something was lost and all this could tell was not to be had
  state BLOB,                        -- the last one: it can be long, and who wants what is behind it reads all of it
  PRIMARY KEY(account_id, scope)
) STRICT, WITHOUT ROWID;

-- Messages

CREATE TABLE message(
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  account_id INTEGER NOT NULL,
  thread_id INTEGER NOT NULL,
  -- The address on the server: remote_id, or box_id and uid. For rows without one see rows.rs.
  remote_id TEXT,
  box_id INTEGER,                    -- mailbox that uid belongs to, or in which a waiting row is expected
  uid INTEGER,
  loose INTEGER NOT NULL,            -- 1: has no address
  waiting INTEGER,                   -- tick since when it should have got a new one
  gone_at INTEGER,                   -- time since when it is in no mailbox at all
  born INTEGER NOT NULL,             -- tick at which this row was made
  seen INTEGER NOT NULL,             -- tick at which the message was last known to be where it is
  global_id TEXT,
  revision TEXT,                     -- of the content
  mid INTEGER,                       -- hash of account and Message-ID
  match_key INTEGER NOT NULL,        -- hash of what copies of a message have in common
  received_at INTEGER NOT NULL,      -- as the server says
  date INTEGER NOT NULL,             -- what lists are sorted by
  size INTEGER NOT NULL,
  known_flags INTEGER NOT NULL,      -- flags the server can store; the others are ours alone
  remote_flags INTEGER NOT NULL,     -- without queued changes
  flags INTEGER NOT NULL,            -- what the user sees
  traits INTEGER NOT NULL,           -- see message.rs
  category INTEGER NOT NULL,
  fresh INTEGER,                     -- since when it is new mail that rules have not dealt with yet
  body INTEGER NOT NULL DEFAULT 0,   -- see content.rs
  from_name TEXT,
  from_email TEXT NOT NULL,
  rcpt TEXT NOT NULL,                -- JSON [[name, email], …], the first few
  subject TEXT NOT NULL,
  inner_subject TEXT,                -- the one inside the encryption, see sealed.rs
  snippet TEXT NOT NULL,
  chips TEXT,                        -- JSON [[part, name, mime], …], the first few attachments
  attachments INTEGER NOT NULL
) STRICT;
CREATE INDEX message_thread ON message(thread_id);
CREATE UNIQUE INDEX message_uid ON message(box_id, uid) WHERE uid IS NOT NULL;
CREATE UNIQUE INDEX message_remote ON message(account_id, remote_id) WHERE remote_id IS NOT NULL;
CREATE INDEX message_received ON message(account_id, received_at) WHERE remote_id IS NOT NULL;
CREATE INDEX message_global ON message(account_id, global_id) WHERE global_id IS NOT NULL;
CREATE INDEX message_mid ON message(mid) WHERE mid IS NOT NULL;
CREATE INDEX message_anonymous ON message(match_key) WHERE mid IS NULL;
CREATE INDEX message_loose ON message(match_key) WHERE loose = 1;
CREATE INDEX message_unplaced ON message(account_id) WHERE loose = 1 AND waiting IS NULL AND gone_at IS NULL;
CREATE INDEX message_waiting ON message(account_id, waiting) WHERE waiting IS NOT NULL;
CREATE INDEX message_gone ON message(account_id, gone_at) WHERE gone_at IS NOT NULL;
CREATE INDEX message_fresh ON message(account_id, id) WHERE fresh IS NOT NULL;
CREATE INDEX message_wanted ON message(account_id, date) WHERE body = 0;
CREATE INDEX message_kept ON message(date) WHERE body = 1;
CREATE INDEX message_inner ON message(id) WHERE inner_subject IS NOT NULL;

CREATE TABLE message_detail(
  message_id INTEGER PRIMARY KEY,
  data BLOB NOT NULL                 -- zstd of JSON Detail
) STRICT;

CREATE TABLE body(
  message_id INTEGER PRIMARY KEY,
  text BLOB, html BLOB, calendar BLOB, -- zstd
  truncated INTEGER NOT NULL
) STRICT;

CREATE TABLE message_mailbox(
  message_id INTEGER NOT NULL,
  mailbox_id INTEGER NOT NULL,
  state INTEGER NOT NULL,            -- 1 removing, 2 adding, 3 synced: bit 0 server, bit 1 user
  PRIMARY KEY(message_id, mailbox_id)
) STRICT, WITHOUT ROWID;

-- Conversations

CREATE TABLE thread(
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  account_id INTEGER NOT NULL,
  server_key TEXT,
  subject_key INTEGER,               -- hash of the base subject
  orphan INTEGER NOT NULL,           -- 1: only replies that lost their headers
  first_date INTEGER NOT NULL,
  -- What a list shows. Follows from the messages; maintained by summary.rs.
  date INTEGER NOT NULL,
  total INTEGER NOT NULL DEFAULT 0,
  unread INTEGER NOT NULL DEFAULT 0,
  marks INTEGER NOT NULL DEFAULT 0,
  category INTEGER NOT NULL DEFAULT 0,
  subject TEXT NOT NULL DEFAULT '',
  snippet TEXT NOT NULL DEFAULT '',
  people TEXT NOT NULL DEFAULT '[]',
  recipients TEXT NOT NULL DEFAULT '[]',
  chips TEXT NOT NULL DEFAULT '[]',
  attachments INTEGER NOT NULL DEFAULT 0,
  -- What the user decided. Exists only on this device.
  chosen_category INTEGER,
  muted INTEGER NOT NULL DEFAULT 0,
  snoozed_until INTEGER,
  returned_at INTEGER                -- its snooze ended then; the inbox sorts by this
) STRICT;
-- Not unique: with Settings::conversations off, every message has a conversation of its own.
CREATE INDEX thread_server ON thread(account_id, server_key) WHERE server_key IS NOT NULL;
CREATE INDEX thread_subject ON thread(account_id, subject_key, date);
CREATE INDEX thread_orphan ON thread(account_id, subject_key) WHERE orphan = 1;
CREATE INDEX thread_snooze ON thread(snoozed_until) WHERE snoozed_until IS NOT NULL;

-- Message-IDs that are mentioned in a conversation but were not there at the time, and those of
-- messages that are gone. The ones of messages we have are in message.mid.
CREATE TABLE thread_ref(
  hash INTEGER PRIMARY KEY,
  thread_id INTEGER NOT NULL
) STRICT;
CREATE INDEX thread_ref_thread ON thread_ref(thread_id);

-- Conversations that were merged into another one.
CREATE TABLE thread_alias(
  old_id INTEGER PRIMARY KEY,
  thread_id INTEGER NOT NULL
) STRICT;
CREATE INDEX thread_alias_thread ON thread_alias(thread_id);

-- One row per list a conversation is in. Negative mailbox ids are lists that are not mailboxes,
-- such as Starred; see roles.rs.
CREATE TABLE thread_mailbox(
  thread_id INTEGER NOT NULL,
  mailbox_id INTEGER NOT NULL,
  role INTEGER,
  date INTEGER NOT NULL,
  total INTEGER NOT NULL,
  unread INTEGER NOT NULL,
  PRIMARY KEY(thread_id, mailbox_id)
) STRICT, WITHOUT ROWID;
CREATE INDEX list_mailbox ON thread_mailbox(mailbox_id, date DESC, thread_id DESC);
CREATE INDEX list_role ON thread_mailbox(role, date DESC, thread_id DESC) WHERE role IS NOT NULL;
-- For the names of senders next to the inbox tabs. Their roles start at 24.
CREATE INDEX list_tab ON thread_mailbox(mailbox_id, date DESC) WHERE unread > 0 AND role >= 24;

CREATE TABLE list_count(
  mailbox_id INTEGER PRIMARY KEY,
  account_id INTEGER NOT NULL,
  role INTEGER,
  total INTEGER NOT NULL,
  unread INTEGER NOT NULL
) STRICT;
CREATE INDEX list_count_role ON list_count(role) WHERE role IS NOT NULL;

-- Conversations whose summary has to be computed again, after changes that concern too many of
-- them for one transaction.
CREATE TABLE outdated(thread_id INTEGER PRIMARY KEY) STRICT;

-- Local changes on their way to the server

CREATE TABLE op(
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  account_id INTEGER NOT NULL,
  message_id INTEGER NOT NULL,       -- 0: concerns only a mailbox
  action_id INTEGER,                 -- what the user did, to say what failed
  kind INTEGER NOT NULL,             -- see overlay.rs
  add_flags INTEGER NOT NULL DEFAULT 0,
  del_flags INTEGER NOT NULL DEFAULT 0,
  add_boxes TEXT NOT NULL DEFAULT '[]',
  del_boxes TEXT NOT NULL DEFAULT '[]',
  from_box INTEGER,
  to_box INTEGER,
  replaces INTEGER,                  -- append: older version, to be deleted afterwards
  sent INTEGER,                      -- tick of the first attempt that may have worked
  busy INTEGER,                      -- tick of the attempt that is being made
  hold INTEGER,                      -- only after a sync of its mailbox that began after this tick; 0: it was there
  failures INTEGER NOT NULL DEFAULT 0,
  max_refs INTEGER,                  -- after a failure: try again with fewer messages at once
  parked INTEGER NOT NULL DEFAULT 0  -- not to be sent: 1 refused for good, 2 meant to stay here
) STRICT;
CREATE INDEX op_message ON op(message_id, id);
CREATE INDEX op_account ON op(account_id, id);
CREATE INDEX op_busy ON op(busy) WHERE busy IS NOT NULL;

CREATE TABLE action(
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  at INTEGER NOT NULL,
  what TEXT NOT NULL,                -- JSON api::Action
  senders TEXT NOT NULL DEFAULT '[]' -- JSON [[email, former category], …]
) STRICT;
CREATE TABLE action_message(
  action_id INTEGER NOT NULL,
  message_id INTEGER NOT NULL,
  add_flags INTEGER NOT NULL,        -- what really changed, not what was asked for
  del_flags INTEGER NOT NULL,
  entered TEXT NOT NULL,             -- JSON arrays of mailbox ids
  "left" TEXT NOT NULL,
  binned INTEGER NOT NULL,           -- 1: it was in Trash or Junk afterwards
  PRIMARY KEY(action_id, message_id)
) STRICT, WITHOUT ROWID;
CREATE INDEX action_message_message ON action_message(message_id);
CREATE TABLE action_thread(
  action_id INTEGER NOT NULL,
  thread_id INTEGER NOT NULL,
  before TEXT NOT NULL,              -- JSON Choice
  after TEXT NOT NULL,
  PRIMARY KEY(action_id, thread_id)
) STRICT, WITHOUT ROWID;
CREATE INDEX action_thread_thread ON action_thread(thread_id);

-- Files

CREATE TABLE file(
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  name TEXT NOT NULL UNIQUE,
  size INTEGER NOT NULL,
  durable INTEGER NOT NULL,          -- 1: known to be on disk, whatever happens to the machine
  stored_at INTEGER NOT NULL
) STRICT;
CREATE TABLE file_ref(
  owner INTEGER NOT NULL,            -- kind of owner, see content.rs
  owner_id INTEGER NOT NULL,
  part TEXT NOT NULL,
  file_id INTEGER NOT NULL,
  PRIMARY KEY(owner, owner_id, part)
) STRICT, WITHOUT ROWID;
CREATE INDEX file_ref_file ON file_ref(file_id);

-- Written by other modules, read by lists

CREATE TABLE contact(
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  email TEXT NOT NULL UNIQUE,        -- lower-case
  name TEXT NOT NULL,
  frequency INTEGER NOT NULL DEFAULT 0,
  last_contact INTEGER,
  saved INTEGER NOT NULL DEFAULT 0,
  allow_images INTEGER NOT NULL DEFAULT 0,
  blocked INTEGER NOT NULL DEFAULT 0,
  category INTEGER
) STRICT;
CREATE INDEX contact_category ON contact(email) WHERE category IS NOT NULL;

-- Certificates the user accepted although nobody vouches for them.
CREATE TABLE certificate(
  host TEXT NOT NULL,
  port INTEGER NOT NULL,
  sha256 TEXT NOT NULL,
  problem TEXT NOT NULL,             -- JSON CertificateProblem
  PRIMARY KEY(host, port, sha256)
) STRICT, WITHOUT ROWID;

-- The public key of the last certificate somebody vouched for.
CREATE TABLE server_key(
  host TEXT NOT NULL,
  port INTEGER NOT NULL,
  public_key TEXT NOT NULL,
  PRIMARY KEY(host, port)
) STRICT, WITHOUT ROWID;

-- Whatever else the engine wants to find again. Account 0 stands for none.
CREATE TABLE note(
  account_id INTEGER NOT NULL,
  name TEXT NOT NULL,
  value TEXT NOT NULL,
  PRIMARY KEY(account_id, name)
) STRICT, WITHOUT ROWID;

CREATE TABLE draft(
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  account_id INTEGER NOT NULL,
  rev INTEGER NOT NULL,
  thread_id INTEGER,
  message_id INTEGER,                -- the copy in the Drafts mailbox
  content TEXT NOT NULL,             -- JSON api::Draft
  updated_at INTEGER NOT NULL
) STRICT;
CREATE INDEX draft_thread ON draft(thread_id) WHERE thread_id IS NOT NULL;
CREATE INDEX draft_message ON draft(message_id) WHERE message_id IS NOT NULL;

CREATE TABLE outbox(
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  account_id INTEGER NOT NULL,
  thread_id INTEGER NOT NULL,
  message_id INTEGER,                -- the message itself, until its copy in Sent takes over the row
  draft_id INTEGER,
  state INTEGER NOT NULL,            -- order of api::OutboxState
  scheduled INTEGER NOT NULL,        -- 1: the user chose the time
  send_at INTEGER NOT NULL,
  attempts INTEGER NOT NULL DEFAULT 0,
  recipients TEXT NOT NULL,          -- JSON [Address, …]
  subject TEXT NOT NULL,
  error TEXT,                        -- JSON ApiError
  rejected TEXT NOT NULL DEFAULT '[]' -- JSON [RejectedRecipient, …]
) STRICT;
CREATE INDEX outbox_time ON outbox(scheduled, send_at, id);
CREATE INDEX outbox_thread ON outbox(thread_id);
CREATE INDEX outbox_message ON outbox(message_id) WHERE message_id IS NOT NULL;

-- Messages being written; see drafts/mod.rs

ALTER TABLE draft ADD COLUMN phase INTEGER NOT NULL DEFAULT 0; -- 0: being written, 1: only an id so far, 2: discarded, 3: in the outbox
-- These are for drafts that are put away. Nothing else finds them: they have neither thread_id nor message_id.
ALTER TABLE draft ADD COLUMN home INTEGER;        -- the conversation it was in
ALTER TABLE draft ADD COLUMN action_id INTEGER;   -- what has discarded it, for undo
ALTER TABLE draft ADD COLUMN uploaded_at INTEGER; -- when an upload was queued last
ALTER TABLE draft ADD COLUMN waits INTEGER;       -- since when it differs from what was uploaded
ALTER TABLE draft ADD COLUMN secret INTEGER NOT NULL DEFAULT 0; -- 1: its quote is from an encrypted message, whatever anybody says later
CREATE INDEX draft_waits ON draft(waits) WHERE waits IS NOT NULL;
CREATE INDEX draft_action ON draft(action_id) WHERE action_id IS NOT NULL;
CREATE INDEX draft_account ON draft(account_id);
CREATE INDEX draft_reserved ON draft(phase) WHERE phase = 1;
CREATE INDEX op_replaces ON op(replaces) WHERE replaces IS NOT NULL;
CREATE TABLE draft_file(
  draft_id INTEGER NOT NULL,
  id TEXT NOT NULL,                  -- also the name of the part in file_ref
  position INTEGER NOT NULL,
  name TEXT NOT NULL,
  mime TEXT NOT NULL,
  content_id TEXT,                   -- set for pictures placed in the text
  was_encrypted INTEGER NOT NULL,    -- it came from an encrypted message
  PRIMARY KEY(draft_id, id)
) STRICT, WITHOUT ROWID;

-- Messages on their way out; see outbox/mod.rs

ALTER TABLE outbox ADD COLUMN keep INTEGER NOT NULL DEFAULT 1; -- 0: a letter nobody needs a copy of
ALTER TABLE outbox ADD COLUMN related INTEGER;    -- the message it answers or forwards
ALTER TABLE outbox ADD COLUMN related_flags INTEGER NOT NULL DEFAULT 0; -- set there when somebody has this one
ALTER TABLE outbox ADD COLUMN action_id INTEGER;  -- what has archived the conversation, as long as that can be taken back
ALTER TABLE outbox ADD COLUMN sent_at INTEGER;    -- when for the first time no copy was left to be sent
ALTER TABLE outbox ADD COLUMN expected INTEGER NOT NULL DEFAULT 0; -- 1: the server puts a copy into Sent by itself
CREATE INDEX outbox_related ON outbox(related) WHERE related IS NOT NULL;
CREATE INDEX outbox_action ON outbox(action_id) WHERE action_id IS NOT NULL;
CREATE TABLE outbox_copy(
  id INTEGER PRIMARY KEY AUTOINCREMENT, -- never used again, so a late answer cannot be about another one
  outbox_id INTEGER NOT NULL,
  state INTEGER NOT NULL,            -- as in outbox
  due_at INTEGER,                    -- when to hand it out; NULL: only if the user says so
  since INTEGER,                     -- when due_at was set, if it means "in ten seconds"; NULL: the user chose the time
  envelope TEXT NOT NULL,            -- JSON; the recipients are those who do not have it yet
  rejected TEXT NOT NULL DEFAULT '[]', -- JSON [RejectedRecipient, …]
  attempts INTEGER NOT NULL DEFAULT 0, -- how often it was handed out
  accepted INTEGER NOT NULL DEFAULT 0, -- 1: somebody has it
  doubt INTEGER NOT NULL DEFAULT 0,  -- 1: somebody may have it
  error TEXT                         -- JSON ApiError
) STRICT;
CREATE INDEX outbox_copy_due ON outbox_copy(due_at, id) WHERE due_at IS NOT NULL;
CREATE INDEX outbox_copy_entry ON outbox_copy(outbox_id);
CREATE TABLE outbox_known( -- letters that the program has written by itself, so that none goes out twice
  account_id INTEGER NOT NULL,
  message_id TEXT NOT NULL,          -- the Message-ID, which says what the letter is about
  outbox_id INTEGER NOT NULL,        -- this and the next two: the answer that was given
  thread_id INTEGER NOT NULL,
  send_at INTEGER NOT NULL,
  over_at INTEGER,                   -- since when it is not in the outbox any more; NULL: it still is
  PRIMARY KEY(account_id, message_id)
) STRICT, WITHOUT ROWID;
CREATE UNIQUE INDEX outbox_known_entry ON outbox_known(outbox_id);
CREATE INDEX outbox_known_over ON outbox_known(over_at) WHERE over_at IS NOT NULL;
"#;

/// In `meta` while nobody has made sure that everything is right; see [`crate::Store::needs_check`].
const DOUBT: &str = "doubt";

/// Bring the database to the current version. Returns whether it should be checked.
pub(crate) fn migrate(conn: &Connection) -> Res<bool> {
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    let version = usize::try_from(version).unwrap_or(usize::MAX);
    if version > MIGRATIONS.len() {
        return Err(crate::db::newer().into());
    }
    for (i, sql) in MIGRATIONS.iter().enumerate().skip(version) {
        let step = format!(
            "BEGIN IMMEDIATE; {sql}; PRAGMA user_version={}; COMMIT;",
            i + 1
        );
        if let Err(e) = conn.execute_batch(&step) {
            let _ = conn.execute_batch("ROLLBACK");
            return Err(e.into());
        }
    }
    let mut key = [0u8; 32];
    rand::fill(&mut key);
    conn.execute(
        "INSERT OR IGNORE INTO meta(key, value) VALUES('hash_key', ?1)",
        [&key[..]],
    )?;
    // Whoever carried these out is gone, and with it the knowledge whether it worked. They are
    // repeated; `sent` says that they may have been done already.
    conn.execute("UPDATE op SET busy = NULL WHERE busy IS NOT NULL", [])?;
    // What a server refused once deserves another chance after a while.
    conn.execute(
        "UPDATE op SET parked = 0, failures = 0 WHERE parked = 1",
        [],
    )?;
    crate::drafts::forget_reserved(conn)?;
    crate::outbox::interrupted(conn)?;
    if meta::<i64>(conn, "clean")? == Some(0) {
        set_doubt(conn, true)?;
    }
    Ok(meta::<i64>(conn, DOUBT)?.is_some())
}

/// Remember whether something may be wrong.
pub(crate) fn set_doubt(conn: &Connection, doubt: bool) -> Res<()> {
    if doubt {
        return set_meta(conn, DOUBT, 1);
    }
    conn.execute("DELETE FROM meta WHERE key = ?1", [DOUBT])?;
    Ok(())
}

/// Remember whether the database is closed. Anything but 1 at the start means a crash.
pub(crate) fn set_clean(conn: &Connection, clean: bool) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO meta(key, value) VALUES('clean', ?1) ON CONFLICT DO UPDATE SET value = excluded.value",
        [i64::from(clean)],
    )?;
    Ok(())
}

/// Read the beginning of every table. Finds gross damage in about a millisecond; a page that is
/// damaged further down is reported when it is read, because each one carries a checksum.
pub(crate) fn probe(conn: &Connection) -> Res<()> {
    let mut names =
        conn.prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND rootpage > 0")?;
    let mut rows = names.query([])?;
    while let Some(r) = rows.next()? {
        let table: String = r.get(0)?;
        conn.query_row(
            &format!("SELECT count(*) FROM (SELECT * FROM \"{table}\" LIMIT 1)"),
            [],
            |_| Ok(()),
        )?;
    }
    Ok(())
}

/// Start of a range of ticks that no earlier run has used. Ticks must keep growing, and this way that
/// costs one write per start instead of one per tick.
pub(crate) fn new_epoch(conn: &Connection) -> Res<i64> {
    let epoch: i64 = conn.query_row(
        "INSERT INTO meta(key, value) VALUES('epoch', 1) ON CONFLICT DO UPDATE SET value = value + 1 RETURNING value",
        [],
        |r| r.get(0),
    )?;
    Ok(epoch << 32)
}

/// Hand unused pages back to the operating system, a few at a time. Returns whether there is more
/// to do.
pub(crate) fn shrink(conn: &Connection) -> Res<bool> {
    let free: i64 = conn.query_row("PRAGMA freelist_count", [], |r| r.get(0))?;
    let pages: i64 = conn.query_row("PRAGMA page_count", [], |r| r.get(0))?;
    // A little slack is useful: new mail goes there without growing the file.
    if free < 2048 || free < pages / 8 {
        return Ok(false);
    }
    // Works one page per step, so it has to be run to the end.
    let mut vacuum = conn.prepare("PRAGMA incremental_vacuum(512)")?;
    let mut rows = vacuum.query([])?;
    while rows.next()?.is_some() {}
    Ok(true)
}

/// Write a value to `meta`.
pub(crate) fn set_meta(conn: &Connection, key: &str, value: i64) -> Res<()> {
    conn.prepare_cached("INSERT INTO meta(key, value) VALUES(?1, ?2) ON CONFLICT DO UPDATE SET value = excluded.value")?
        .execute(params![key, value])?;
    Ok(())
}

/// Read a value from `meta`.
pub(crate) fn meta<T: rusqlite::types::FromSql>(conn: &Connection, key: &str) -> Res<Option<T>> {
    Ok(conn
        .prepare_cached("SELECT value FROM meta WHERE key = ?1")?
        .query_row(params![key], |r| r.get(0))
        .optional()?)
}
