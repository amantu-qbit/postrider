//! The contract between the sync engine and the protocol crates.
//!
//! # The model
//!
//! A provider exposes *mailboxes* and *scopes*. A scope is the unit that has its own sync state: one
//! IMAP folder, one Graph folder, or a whole JMAP account. The engine calls, per scope and never
//! concurrently for the same scope:
//!
//! 1. [`MailProvider::sync`] – bring the part of the scope we already cover up to date: new
//!    messages, flag and mailbox changes, removals. On the first call there is no state yet; the
//!    provider then fetches one screenful or two of the newest messages and returns, so that the
//!    inbox is usable within a second.
//! 2. [`MailProvider::backfill`] – extend the covered range towards older messages by one chunk.
//!    Called repeatedly at low priority until it reports `done`.
//!
//! Both hand over their results through [`SyncContext::commit`]. A batch and the state that
//! describes it are written in one transaction, so a crash at any point loses at most the batch in
//! flight and never skips or duplicates mail.
//!
//! # Rules for implementations
//!
//! * Report server truth only. Local changes that are still queued are the store's business; it
//!   overlays them. Never read or guess local intent.
//! * Per account, `sync`, `backfill` and `apply` never run at the same time, so an operation and a
//!   report about its effect cannot cross. Reading (`fetch_*`, `search`) may happen at any time.
//! * Commit in batches of at most a few hundred messages and drop them afterwards. Memory use must
//!   not grow with mailbox size.
//! * Pipeline. One round trip per message is a bug.
//! * No state does not mean an empty store. Every range that the first `sync` or a `backfill` covers
//!   comes with `RetainUids` or `RetainIds`, which is how leftovers from before are found.
//! * Put removals before additions, so that a message with a new address finds its old row.
//! * What `sync` reports was read from the server after the call began, because the store compares that moment
//!   with what the user has done. One that reports `more` goes on with the next call, and began with the first.
//! * `sync` goes on from the state it gets. If that is of no use any more it returns `StateExpired` and never
//!   starts over by itself. The store has to know of it, or what comes a second time would be new mail.
//! * Describe a message in full, with `Upsert`, when it comes into a mailbox that is kept on this device and was
//!   in none of these before. What is only in others may have been deleted here.
//! * IMAP: a message marked `\Deleted` is gone. `Remove` it when the mark appears, `Upsert` it when
//!   the mark disappears. Never send a plain `EXPUNGE` while others may have marked mail of their
//!   own (RFC 4315, 2.1).
//! * `Priority::Interactive` calls must not wait for background work: use a separate connection.
//! * Never log or put into an error: credentials, tokens, subjects, addresses, bodies.
//! * Map errors to [`ErrorKind`](crate::ErrorKind) exactly; the engine's retry policy depends on it.
//! * All futures must be cancel-safe in the sense that dropping one leaves the provider usable: a
//!   connection abandoned mid-command is discarded, not reused.

use crate::{Address, Error, Flags, MailboxKind, MailboxRole, MessageHeaders, Result, Timestamp};
use async_trait::async_trait;
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc;

/// What the connected server can do. Known after [`MailProvider::verify`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(default)]
pub struct ProviderCaps {
    /// A message can be in several mailboxes at once (Google, JMAP).
    pub multi_mailbox: bool,
    /// Custom keywords can be stored, so labels sync.
    pub keywords: bool,
    /// The server tells us about changes without polling.
    pub push: bool,
    pub server_search: bool,
    /// The provider assigns thread ids.
    pub server_threads: bool,
    pub quota: bool,
    /// The provider can send mail itself.
    pub submission: bool,
    /// The server stores a copy of submitted mail in Sent on its own.
    pub auto_saves_sent: bool,
    pub vacation: bool,
    pub create_mailboxes: bool,
    /// The server is a drop box (POP3) and the store the only lasting copy. `sync` never reports a
    /// removal, and mail whose raw form is not stored whole is never discarded or evicted.
    pub drop_box: bool,
    /// Names of notable protocol features, for the diagnostics page.
    pub features: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteMailbox {
    /// Identifier used in every other call. For IMAP this is the full mailbox name, always in the same
    /// encoding: the server sends another one after `ENABLE UTF8=ACCEPT`. For keywords
    /// `kw:<keyword>`, for Google labels `gl:<label>`.
    pub remote_id: String,
    /// Decoded names from the root to this mailbox. The last one is what the user sees.
    pub path: Vec<String>,
    pub parent: Option<String>,
    /// Survives a rename made anywhere: MAILBOXID, else UIDVALIDITY if no other mailbox in the list
    /// has the same. `None` where `remote_id` never changes, or if there is nothing of the kind.
    pub stable_id: Option<String>,
    pub role: Option<MailboxRole>,
    /// `Label` if a message can be in this one and in others at the same time. With Google that includes the inbox,
    /// Sent and Drafts; only All Mail, Spam and Trash are folders there, and a message is in one of these.
    pub kind: MailboxKind,
    /// `false` for pure hierarchy nodes that cannot hold messages.
    pub selectable: bool,
    pub subscribed: bool,
    pub can_rename: bool,
    pub can_delete: bool,
    /// Server-side counts when they came for free.
    pub total: Option<u32>,
    pub unread: Option<u32>,
    /// Hex colour, if the server stores one.
    pub color: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncScope {
    /// Key under which the state is stored.
    pub id: String,
    /// `remote_id`s of the mailboxes this scope feeds, without those that are not kept on this
    /// device. The provider remembers in its state which of them it has covered; one that is added
    /// later is filled by `backfill`.
    ///
    /// A mailbox that is only another view of the rest needs no scope: a keyword, or a folder that shows all marked
    /// mail. With Google, the scope of the labels reads All Mail, whether that is kept or not.
    pub mailboxes: Vec<String>,
    /// Lower syncs first. 0 is reserved for the scope that feeds the inbox.
    pub rank: u8,
    /// `None` when the scope's changes are always announced by `watch`; otherwise how often the
    /// engine should call `sync` anyway.
    pub poll: Option<std::time::Duration>,
}

/// Where a message lives on the server.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RemoteRef {
    /// IMAP. Only valid together with the UIDVALIDITY it was seen under.
    Uid {
        mailbox: String,
        uidvalidity: u32,
        uid: u32,
    },
    /// Everything else: JMAP Email id, Graph immutable id, EWS ItemId, POP3 UIDL.
    Id(String),
}

/// Transfer encoding of a body part as stored on the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferEncoding {
    /// 7bit, 8bit, binary: use as is.
    #[default]
    Identity,
    Base64,
    QuotedPrintable,
}

impl TransferEncoding {
    /// Unknown encodings are treated as identity, as RFC 2045 section 6.4 suggests.
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "base64" => Self::Base64,
            "quoted-printable" => Self::QuotedPrintable,
            _ => Self::Identity,
        }
    }
}

/// One leaf of the MIME tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemotePart {
    /// What the server needs to return just this part: an IMAP section number such as `1.2`, a
    /// JMAP blob id, a Graph or EWS attachment id. For parts of a locally held raw message it is
    /// the IMAP-style section number.
    pub id: String,
    /// Lower-case `type/subtype`.
    pub mime: String,
    pub charset: Option<String>,
    pub encoding: TransferEncoding,
    pub name: Option<String>,
    /// Decoded size in bytes where known, otherwise a close estimate.
    pub size: u64,
    /// Without angle brackets.
    pub content_id: Option<String>,
    pub role: PartRole,
    /// Shown, in order, when the message is rendered as plain text.
    pub in_text: bool,
    /// Shown, in order, when the message is rendered as HTML. A part can be in both renderings: a
    /// plain-text footer added by a mailing list, for example.
    pub in_html: bool,
}

/// Assigned by [`classify`](crate::structure::classify).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PartRole {
    /// Text that is the message itself; see `in_text` and `in_html`.
    Body,
    /// Referenced from the HTML by `cid:`; not listed as an attachment.
    Inline,
    /// Listed for the user. Pictures placed between text parts are also displayed in the flow.
    Attachment,
    /// `text/calendar` with a `method`, i.e. an invitation or a reply to one.
    Calendar,
    /// A detached signature, a PGP/MIME version part, or similar plumbing. Not shown.
    Plumbing,
}

/// Flags as far as this server knows them. The store keeps its own value for bits outside `known`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemoteFlags {
    pub known: Flags,
    pub set: Flags,
}

/// A message as the server describes it, without necessarily having its body.
#[derive(Debug, Clone)]
pub struct RemoteMessage {
    pub r#ref: RemoteRef,
    /// Identifies the same message across mailboxes and across UID changes, where the server
    /// offers such an id (X-GM-MSGID, EMAILID, JMAP id, Graph immutable id).
    pub global_id: Option<String>,
    pub thread_key: Option<String>,
    /// `remote_id`s. With `multi_mailbox` every mailbox and label that holds the message; on folder
    /// servers the folder of this copy. Both with its keyword labels.
    pub mailboxes: Vec<String>,
    pub flags: RemoteFlags,
    /// Version of the content where it can change under the same `ref` (drafts on Exchange). Stored
    /// parts, preview and body are dropped when it differs and kept otherwise.
    pub revision: Option<String>,
    pub received_at: Timestamp,
    pub size: u64,
    pub headers: HeaderData,
    /// Leaf parts in document order. Empty if unknown until the content is fetched.
    pub parts: Vec<RemotePart>,
    pub preview: Option<String>,
    /// Set when the content came along at no extra cost (POP3, small messages).
    pub content: Option<RemoteContent>,
}

#[derive(Debug, Clone)]
pub enum HeaderData {
    /// Raw header lines, all or a selection, CRLF separated. Parsed by `pr-mime`.
    Raw(Bytes),
    Parsed(Box<MessageHeaders>),
}

#[derive(Debug, Clone)]
pub enum RemoteContent {
    /// The complete RFC 5322 message.
    Raw(Bytes),
    /// Individual text parts, still transfer-encoded and in their original charset.
    Encoded(Vec<EncodedPart>),
    /// Text the server already decoded.
    Decoded {
        text: Option<String>,
        html: Option<String>,
        calendar: Option<String>,
    },
}

#[derive(Debug, Clone)]
pub struct EncodedPart {
    pub part: RemotePart,
    pub data: Bytes,
    /// The part is longer than what was fetched.
    pub truncated: bool,
}

/// Opaque to the engine. Small: it is rewritten with every batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncState(pub Vec<u8>);

impl SyncState {
    pub fn encode<T: Serialize>(v: &T) -> Result<Self> {
        Ok(Self(serde_json::to_vec(v)?))
    }
    /// An unreadable state is reported as expired, which makes the engine start the scope over.
    pub fn decode<T: serde::de::DeserializeOwned>(&self) -> Result<T> {
        serde_json::from_slice(&self.0).map_err(|_| Error::state_expired("unreadable sync state"))
    }
}

#[derive(Debug, Clone)]
pub enum RemoteChange {
    /// A mailbox or label that `list_mailboxes` did not mention. Precedes the first change naming it.
    /// From then on it belongs to this scope, whose `Remove` counts for it as well. One that belongs to
    /// another scope is not announced but only named in `mailboxes`: the engine then asks for the list and
    /// the scopes again. This also happens to mail in a mailbox that was made a moment ago.
    Mailbox(Box<RemoteMailbox>),
    /// The same `ref` is the same message. An unknown `ref` continues a row that has lost its
    /// address, and with `multi_mailbox` also a living one with this `global_id`, whose address and
    /// mailboxes it replaces. Elsewhere copies share the id (RFC 8474, 5.1) and stay two rows.
    /// Empty `parts` and `None` in `preview` and `content` mean "not known", never "gone".
    Upsert(Box<RemoteMessage>),
    /// Only flags and/or mailboxes changed. Ignored if the message is unknown, so a provider that cannot
    /// be sure of that sends `Upsert`.
    Update {
        r#ref: RemoteRef,
        flags: Option<RemoteFlags>,
        mailboxes: Option<Vec<String>>,
    },
    /// The message has left the mailboxes of this scope. Ignored if by now it is in another one's.
    /// Its row stays; see "Rows outlive addresses" in docs/ARCHITECTURE.md.
    Remove(RemoteRef),
    /// IMAP: of the UIDs in `range`, exactly those in `present` still exist. Lets the store find
    /// removals with a set difference when the server cannot list them.
    RetainUids {
        mailbox: String,
        uidvalidity: u32,
        range: UidRange,
        present: UidSet,
    },
    /// The same for servers without UIDs: of the messages of this scope received in `from..until`,
    /// exactly those in `present` still exist. Server times are truncated to seconds, not rounded. A mailbox
    /// that is filled again after a while reports what is gone in the same way.
    RetainIds {
        from: Timestamp,
        until: Timestamp,
        present: Vec<String>,
    },
    /// Addresses in this mailbox under any other UIDVALIDITY are void. The rows stay and wait for
    /// their new address. Harmless to repeat, so it can start every sync that has no state.
    ResetMailbox { mailbox: String, uidvalidity: u32 },
}

#[derive(Debug, Clone, Default)]
pub struct SyncBatch {
    pub changes: Vec<RemoteChange>,
    /// The state that is true once `changes` are applied. `None` leaves the stored state alone.
    pub state: Option<SyncState>,
}

/// Implemented by the engine on top of the store.
#[async_trait]
pub trait SyncContext: Send + Sync {
    /// The state committed last for this scope.
    fn state(&self) -> Option<SyncState>;
    /// Write changes and state atomically. Returns once durable. Provides back-pressure.
    async fn commit(&self, batch: SyncBatch) -> Result<()>;
    /// UIDs the store holds for an IMAP mailbox under this UIDVALIDITY.
    async fn known_uids(&self, mailbox: &str, uidvalidity: u32) -> Result<UidSet>;
    /// Ids under which the store holds messages at present. For drop boxes, whose server lists everything each
    /// time; others use `RetainIds`, because 100 000 Exchange ids take 30 MB.
    async fn known_ids(&self) -> Result<Vec<String>>;
    /// Messages received before this are not wanted. `None` means everything.
    fn oldest_wanted(&self) -> Option<Timestamp>;
    /// Report progress to the UI. `total` may be an estimate.
    fn progress(&self, done: u64, total: Option<u64>);
    /// Check between batches; return `ErrorKind::Cancelled` when set.
    fn is_cancelled(&self) -> bool;
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncReport {
    pub added: u32,
    pub updated: u32,
    pub removed: u32,
    /// There is more; call again. Set after about a second, so that queued operations get a turn.
    pub more: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BackfillReport {
    pub added: u32,
    /// Nothing older is left, or `oldest_wanted` was reached.
    pub done: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Priority {
    /// The user is waiting for it.
    Interactive,
    Background,
}

/// Sent by [`MailProvider::watch`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteSignal {
    /// Something changed in these scopes; call `sync`.
    Changed { scopes: Vec<String> },
    /// The list of mailboxes changed.
    MailboxesChanged,
    /// Connected and listening. Sent once per established watch, so the engine knows that from now
    /// on nothing will be missed and it only needs one catch-up `sync`.
    Listening,
}

/// A message whose text parts are wanted, with what we already know about its structure. If `fetch_content`
/// ends with an error, those that got no answer have to be asked for again.
#[derive(Debug, Clone)]
pub struct ContentRequest {
    /// Chosen by the caller and handed back with the result.
    pub token: u64,
    pub r#ref: RemoteRef,
    pub parts: Vec<RemotePart>,
    /// Signed and encrypted messages must arrive complete and byte-exact.
    pub want_raw: bool,
    /// Per text part. Longer ones are truncated and marked as such.
    pub max_part_bytes: u64,
}

#[async_trait]
pub trait ContentSink: Send + Sync {
    /// Called once per request, in any order. `NotFound` if the message has disappeared.
    async fn content(&self, token: u64, result: Result<RemoteContent>) -> Result<()>;
}

/// A message to upload or send that does not have to be in memory.
#[async_trait]
pub trait MessageSource: Send + Sync {
    /// Exact length in bytes.
    fn len(&self) -> u64;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// A fresh reader from the start. CRLF line endings, no dot-stuffing.
    async fn open(&self) -> Result<Box<dyn AsyncRead + Send + Unpin>>;
}

#[async_trait]
impl MessageSource for Bytes {
    fn len(&self) -> u64 {
        Bytes::len(self) as u64
    }
    async fn open(&self) -> Result<Box<dyn AsyncRead + Send + Unpin>> {
        Ok(Box::new(std::io::Cursor::new(self.clone())))
    }
}

/// A change to make on the server. The engine may repeat an operation whose outcome it did not
/// learn, so every one of them has to be idempotent. Messages already in the requested state count
/// as success. Messages that are not where the `ref` says are reported as `missing`, and a `ref`
/// under another UIDVALIDITY makes the whole operation fail with `StateExpired` before anything is
/// changed: in both cases the engine syncs the scope and resolves the address again.
pub enum RemoteOp<'a> {
    SetFlags {
        refs: Vec<RemoteRef>,
        add: Flags,
        remove: Flags,
    },
    /// Add and remove mailboxes of kind `Label`, by `remote_id` (`kw:…` and `gl:…` included).
    SetLabels {
        refs: Vec<RemoteRef>,
        add: Vec<String>,
        remove: Vec<String>,
    },
    /// Out of `from` and into `to`. On multi-mailbox servers other memberships stay.
    Move {
        refs: Vec<RemoteRef>,
        from: String,
        to: String,
    },
    /// The original stays where it is. Nothing in the program asks for this at present: `SetLabels` and
    /// `Move` cover what a user can do.
    Copy { refs: Vec<RemoteRef>, to: String },
    /// Permanently.
    Delete { refs: Vec<RemoteRef> },
    /// The same for our copies of drafts, each with its `revision`: only what still is a draft, in this mailbox and
    /// at that revision. Many servers send a draft by moving it to another mailbox under the id that it had, and
    /// then a plain `Delete` would take what was sent. What has become something else stays, and is in `failed` with
    /// `Conflict`. An address that belongs to one mailbox alone, as the UIDs of IMAP do, says enough by itself.
    DeleteDrafts {
        mailbox: String,
        drafts: Vec<(RemoteRef, Option<String>)>,
    },
    /// Drop boxes only: free the space on the server and keep the message here. Sent only when the
    /// raw message is on disk and that fact is committed with `synchronous=FULL`.
    Discard { refs: Vec<RemoteRef> },
    /// Store a message. `message_id` is its Message-ID and differs for every version of a draft, so
    /// that a retry cannot take the old version for the new one. `replace` with its `revision` is
    /// deleted after the new one is known to exist, and only if it is still that version. If it is not
    /// where the `ref` says it is reported as `missing`, or old versions of drafts would stay for ever.
    /// If it cannot be deleted it is in `failed`, with `Conflict` if it is another version by now: both stay then.
    /// It can also be the copy that the server has made of a letter: see [`SubmitReceipt::server_id`].
    Append {
        mailbox: String,
        message: &'a dyn MessageSource,
        flags: Flags,
        received_at: Option<Timestamp>,
        message_id: String,
        replace: Option<(RemoteRef, Option<String>)>,
    },
    /// What it is for is not said, and no server is told: that this is the archive now, only the store remembers.
    CreateMailbox {
        name: String,
        parent: Option<String>,
        kind: MailboxKind,
    },
    /// New last path component and, if `Some`, a new parent (`Some(None)` moves to the root).
    RenameMailbox {
        mailbox: String,
        name: String,
        parent: Option<Option<String>>,
    },
    /// Fails with `Invalid` if it has children, or if it is a folder that holds messages. Those with a label
    /// only lose it.
    DeleteMailbox { mailbox: String },
    /// Permanently delete what was in Trash or Junk when the user asked: up to this UIDVALIDITY and
    /// UID on IMAP, received until then elsewhere. With `multi_mailbox`, mail that is also filed
    /// elsewhere only leaves this mailbox.
    EmptyMailbox {
        mailbox: String,
        received_until: Timestamp,
        last_uid: Option<(u32, u32)>,
    },
}

#[derive(Debug, Clone, Default)]
pub struct OpOutcome {
    /// Old and new location for messages whose address changed, and of copies. A `None` means the message
    /// was moved but the server did not say where to; the next sync of the target will find it. One that has kept
    /// its address is not listed: where it is now follows from the operation, and whatever else the server has
    /// changed with it (labels of a message that leaves Google's trash) comes with the next sync.
    pub moved: Vec<(RemoteRef, Option<RemoteRef>)>,
    /// Location of an appended message, if the server told us.
    pub created: Option<RemoteRef>,
    /// The mailbox after `CreateMailbox` or `RenameMailbox`.
    pub mailbox: Option<RemoteMailbox>,
    /// `remote_id`s that changed with a rename, old and new, children included.
    pub renamed: Vec<(String, String)>,
    /// Messages that are not where the `ref` says. This ends a deletion, and a move that was tried before. Any
    /// other operation waits until a sync has found the message again, or it is known to be gone.
    pub missing: Vec<RemoteRef>,
    /// Messages the server refused or did not get to. `apply` fails only if nothing was changed.
    pub failed: Vec<(RemoteRef, Error)>,
}

/// Search terms a server can evaluate. Derived from the user's query; terms that cannot be
/// expressed are dropped and the engine filters the results locally.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoteQuery {
    /// `remote_id`; `None` searches everywhere the server allows.
    pub mailbox: Option<String>,
    /// All must match, each anywhere in the message.
    pub text: Vec<String>,
    pub from: Vec<String>,
    pub to: Vec<String>,
    pub subject: Vec<String>,
    /// To the second, by the time of receipt. A server that only knows days gets one more at each end, and what
    /// it finds beyond the limits is left out.
    pub since: Option<Timestamp>,
    pub before: Option<Timestamp>,
    pub unread: Option<bool>,
    pub flagged: Option<bool>,
    pub has_attachment: Option<bool>,
    pub larger: Option<u64>,
    pub smaller: Option<u64>,
    /// The whole query, written so that Google understands it (X-GM-RAW).
    pub raw: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Quota {
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub used: u64,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub limit: u64,
}

/// Automatic reply while away.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(default)]
pub struct Vacation {
    pub enabled: bool,
    /// The first moment, the last moment, and `None` for no limit. A server that only knows days gets
    /// those of this computer's time zone, with both ends included.
    #[cfg_attr(feature = "ts", ts(type = "number | null"))]
    pub from: Option<Timestamp>,
    #[cfg_attr(feature = "ts", ts(type = "number | null"))]
    pub until: Option<Timestamp>,
    pub subject: String,
    /// Plain text.
    pub message: String,
    /// Answer only people in the user's contacts, where the server can do that.
    pub contacts_only: bool,
}

#[async_trait]
pub trait MailProvider: Send + Sync {
    /// Connect, sign in and report capabilities. Used to check an account before saving it and to
    /// wake a sleeping connection. Cheap when already connected.
    async fn verify(&self) -> Result<ProviderCaps>;

    /// Without `kw:` labels: no server lists the keywords of an account, so the engine learns them
    /// from [`RemoteChange::Mailbox`] and never deletes one because it is missing here.
    async fn list_mailboxes(&self) -> Result<Vec<RemoteMailbox>>;

    /// Which scopes cover these mailboxes. Pure; does not talk to the server.
    fn scopes(&self, mailboxes: &[RemoteMailbox]) -> Vec<SyncScope>;

    /// Which scopes may have changed since these states, in as few round trips as possible: one
    /// `LIST … RETURN (STATUS …)` on IMAP. Asked before `sync` after a reconnect and at every poll.
    async fn changed(&self, scopes: &[(SyncScope, Option<SyncState>)]) -> Result<Vec<String>> {
        Ok(scopes.iter().map(|(s, _)| s.id.clone()).collect())
    }

    async fn sync(&self, scope: &SyncScope, ctx: &dyn SyncContext) -> Result<SyncReport>;

    /// `StateExpired` if the server has given all messages new addresses since the last `sync`.
    async fn backfill(&self, scope: &SyncScope, ctx: &dyn SyncContext) -> Result<BackfillReport>;

    /// Listen for changes until the connection fails or the future is dropped. Providers without
    /// push return `Unsupported` right away and the engine polls according to `SyncScope::poll`.
    async fn watch(&self, scopes: &[SyncScope], signals: mpsc::Sender<RemoteSignal>) -> Result<()>;

    /// Metadata for messages found by `search` that the store does not have.
    async fn fetch_messages(&self, refs: &[RemoteRef]) -> Result<Vec<RemoteMessage>>;

    async fn fetch_content(
        &self,
        requests: Vec<ContentRequest>,
        priority: Priority,
        sink: &dyn ContentSink,
    ) -> Result<()>;

    /// Stream the complete message as RFC 5322 bytes. Returns the number of bytes written.
    async fn fetch_raw(
        &self,
        r: &RemoteRef,
        priority: Priority,
        out: &mut (dyn AsyncWrite + Send + Unpin),
    ) -> Result<u64>;

    /// Stream one part, transfer-decoded.
    async fn fetch_part(
        &self,
        r: &RemoteRef,
        part: &RemotePart,
        priority: Priority,
        out: &mut (dyn AsyncWrite + Send + Unpin),
    ) -> Result<u64>;

    /// Never runs while a `sync` or `backfill` of this account does. `retry`: an earlier attempt may
    /// have worked, so look for an appended or copied message in the target before making another.
    ///
    /// `NotFound` for a whole operation leaves open whether the mailbox or the messages are gone. The engine asks
    /// for the list of mailboxes and syncs before it tries again.
    async fn apply(&self, op: RemoteOp<'_>, retry: bool) -> Result<OpOutcome>;

    /// Newest first, at most `limit`.
    async fn search(&self, query: &RemoteQuery, limit: u32) -> Result<Vec<RemoteRef>>;

    async fn quota(&self) -> Result<Option<Quota>> {
        Ok(None)
    }
    async fn vacation(&self) -> Result<Vacation> {
        Err(Error::unsupported("This server has no automatic replies"))
    }
    async fn set_vacation(&self, _v: &Vacation) -> Result<()> {
        Err(Error::unsupported("This server has no automatic replies"))
    }

    /// Addresses the server says this account may send from, its own first. Offered as identities.
    async fn identities(&self) -> Result<Vec<Address>> {
        Ok(Vec::new())
    }
    /// How the connection is protected, e.g. "TLS 1.3, X25519MLKEM768, AES-256-GCM". For the
    /// diagnostics page. `None` while nothing is connected.
    fn security(&self) -> Option<String> {
        None
    }

    /// Release idle connections and buffers. They come back on demand.
    async fn trim(&self) {}
    /// Say goodbye. The provider is not used afterwards.
    async fn close(&self) {}
}

/// SMTP envelope. Bcc recipients are only here, never in the message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Envelope {
    /// Empty for a letter that nothing should ever answer. A server that does not take this refuses it with
    /// `Invalid` or `Permission`, and the engine tries again with the address of the account.
    pub mail_from: String,
    pub rcpt_to: Vec<String>,
    /// Refuse to hand the message to any server that cannot promise TLS all the way (RFC 8689).
    pub require_tls: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubmitCaps {
    pub max_size: Option<u64>,
    pub require_tls: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RejectedRecipient {
    pub email: String,
    pub code: Option<u16>,
    pub message: String,
}

#[derive(Debug, Clone, Default)]
pub struct SubmitReceipt {
    pub rejected: Vec<RejectedRecipient>,
    /// The server already put a copy into Sent. If not, that is up to the engine, which files one copy of a letter
    /// however many times it was submitted (in parts, or encrypted for each hidden recipient alone).
    pub saved_to_sent: bool,
    /// The id of that copy, if the server names it. It lacks what only the sender may see (`Bcc`), so the engine
    /// puts its own in the place, with [`RemoteOp::Append`].
    pub server_id: Option<String>,
}

#[async_trait]
pub trait MailSubmitter: Send + Sync {
    async fn verify(&self) -> Result<SubmitCaps>;

    /// Send one message. If at least one recipient was accepted this is `Ok`, with the others
    /// listed in the receipt; if none was, it is an error and nothing was sent.
    ///
    /// Returns [`ErrorKind::Uncertain`](crate::ErrorKind::Uncertain) if the connection failed after
    /// the last byte of the message was sent and before the server answered.
    async fn submit(&self, env: &Envelope, message: &dyn MessageSource) -> Result<SubmitReceipt>;
}

/// Inclusive range of IMAP UIDs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct UidRange {
    pub first: u32,
    pub last: u32,
}

/// A sorted set of UIDs stored as ranges: a mailbox of 100 000 messages usually takes a few hundred
/// bytes.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct UidSet(Vec<UidRange>);

impl UidSet {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn ranges(&self) -> &[UidRange] {
        &self.0
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn len(&self) -> u64 {
        self.0.iter().map(|r| u64::from(r.last - r.first) + 1).sum()
    }
    pub fn first(&self) -> Option<u32> {
        self.0.first().map(|r| r.first)
    }
    pub fn last(&self) -> Option<u32> {
        self.0.last().map(|r| r.last)
    }
    pub fn contains(&self, uid: u32) -> bool {
        self.0
            .binary_search_by(|r| {
                if uid < r.first {
                    std::cmp::Ordering::Greater
                } else if uid > r.last {
                    std::cmp::Ordering::Less
                } else {
                    std::cmp::Ordering::Equal
                }
            })
            .is_ok()
    }
    pub fn insert(&mut self, uid: u32) {
        self.insert_range(uid, uid);
    }
    /// Appending in ascending order is O(1).
    pub fn insert_range(&mut self, a: u32, b: u32) {
        let (mut first, mut last) = if a <= b { (a, b) } else { (b, a) };
        if let Some(tail) = self.0.last_mut() {
            if first > tail.last.saturating_add(1) {
                self.0.push(UidRange { first, last });
                return;
            }
            if first >= tail.first {
                tail.last = tail.last.max(last);
                return;
            }
        } else {
            self.0.push(UidRange { first, last });
            return;
        }
        // General case: merge everything that overlaps or touches.
        let start = self.0.partition_point(|r| r.last.saturating_add(1) < first);
        let mut end = start;
        while end < self.0.len() && self.0[end].first <= last.saturating_add(1) {
            first = first.min(self.0[end].first);
            last = last.max(self.0[end].last);
            end += 1;
        }
        self.0.splice(start..end, [UidRange { first, last }]);
    }
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = u32> + '_ {
        self.0.iter().flat_map(|r| r.first..=r.last)
    }
    /// Elements of `self` that are not in `other`.
    pub fn difference(&self, other: &UidSet) -> UidSet {
        let mut out = UidSet::new();
        let mut j = 0;
        for r in &self.0 {
            let mut at = r.first;
            while j < other.0.len() && other.0[j].last < at {
                j += 1;
            }
            let mut k = j;
            loop {
                match other.0.get(k) {
                    Some(o) if o.first <= r.last => {
                        if o.first > at {
                            out.0.push(UidRange {
                                first: at,
                                last: o.first - 1,
                            });
                        }
                        if o.last >= r.last {
                            break;
                        }
                        at = o.last + 1;
                        k += 1;
                    }
                    _ => {
                        out.0.push(UidRange {
                            first: at,
                            last: r.last,
                        });
                        break;
                    }
                }
            }
        }
        out
    }
    /// Elements within `range`.
    pub fn clamp(&self, range: UidRange) -> UidSet {
        UidSet(
            self.0
                .iter()
                .filter(|r| {
                    range.first <= range.last && r.last >= range.first && r.first <= range.last
                })
                .map(|r| UidRange {
                    first: r.first.max(range.first),
                    last: r.last.min(range.last),
                })
                .collect(),
        )
    }
    /// IMAP sequence-set syntax, e.g. `1:4,7,9:12`. `None` if empty, because IMAP has no way to
    /// write an empty set.
    pub fn to_imap(&self) -> Option<String> {
        use std::fmt::Write;
        if self.0.is_empty() {
            return None;
        }
        let mut s = String::new();
        for (i, r) in self.0.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            let _ = if r.first == r.last {
                write!(s, "{}", r.first)
            } else {
                write!(s, "{}:{}", r.first, r.last)
            };
        }
        Some(s)
    }
    /// Split into sets of at most `n` elements, highest UIDs first. For fetching newest first.
    pub fn chunks_desc(&self, n: u32) -> impl Iterator<Item = UidSet> + '_ {
        let n = n.max(1);
        let mut rest = self.0.iter().rev().copied();
        let mut cur = rest.next();
        std::iter::from_fn(move || {
            let (mut out, mut room) = (Vec::new(), n);
            while let (Some(r), true) = (cur, room > 0) {
                let take = room.min((r.last - r.first).saturating_add(1));
                out.push(UidRange {
                    first: r.last - (take - 1),
                    last: r.last,
                });
                cur = if r.last - r.first < take {
                    rest.next()
                } else {
                    Some(UidRange {
                        last: r.last - take,
                        ..r
                    })
                };
                room -= take;
            }
            out.reverse();
            (!out.is_empty()).then_some(UidSet(out))
        })
    }
}

impl FromIterator<u32> for UidSet {
    fn from_iter<I: IntoIterator<Item = u32>>(it: I) -> Self {
        let mut s = Self::new();
        for u in it {
            s.insert(u);
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn set(v: &[u32]) -> UidSet {
        v.iter().copied().collect()
    }

    /// Small deterministic generator, so failures are reproducible without a dependency.
    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self, below: u32) -> u32 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((self.0 >> 33) as u32) % below
        }
    }

    #[test]
    fn merges_neighbours_in_any_order() {
        assert_eq!(set(&[3, 1, 2, 7, 6, 10]).to_imap().unwrap(), "1:3,6:7,10");
        assert_eq!(set(&[]).to_imap(), None);
        let mut s = set(&[1, 5, 9]);
        s.insert_range(2, 8);
        assert_eq!(s.to_imap().unwrap(), "1:9");
        let mut m = UidSet::new();
        m.insert_range(u32::MAX - 1, u32::MAX);
        m.insert(u32::MAX);
        assert_eq!(m.len(), 2);
    }

    #[test]
    fn behaves_like_a_plain_set() {
        let mut g = Lcg(42);
        for _ in 0..400 {
            let a: BTreeSet<u32> = (0..g.next(40)).map(|_| g.next(60) + 1).collect();
            let b: BTreeSet<u32> = (0..g.next(40)).map(|_| g.next(60) + 1).collect();
            let (sa, sb): (UidSet, UidSet) =
                (a.iter().copied().collect(), b.iter().copied().collect());
            assert_eq!(sa.iter().collect::<BTreeSet<_>>(), a);
            assert_eq!(sa.len(), a.len() as u64);
            assert_eq!(
                sa.difference(&sb).iter().collect::<Vec<_>>(),
                a.difference(&b).copied().collect::<Vec<_>>()
            );
            for u in 0..=62 {
                assert_eq!(sa.contains(u), a.contains(&u));
            }
            let r = UidRange {
                first: 10,
                last: 30,
            };
            assert_eq!(
                sa.clamp(r).iter().collect::<Vec<_>>(),
                a.iter()
                    .copied()
                    .filter(|u| (10..=30).contains(u))
                    .collect::<Vec<_>>()
            );
            let n = g.next(9) + 1;
            let chunks: Vec<UidSet> = sa.chunks_desc(n).collect();
            assert!(chunks.iter().all(|c| c.len() <= u64::from(n)));
            let mut all: Vec<u32> = chunks
                .iter()
                .flat_map(|c| c.iter().rev().collect::<Vec<_>>())
                .collect();
            all.reverse();
            assert_eq!(all, a.iter().copied().collect::<Vec<_>>());
        }
    }

    #[test]
    fn provider_can_be_a_trait_object() {
        fn _takes(_: std::sync::Arc<dyn MailProvider>) {}
    }

    #[test]
    fn ranges_a_server_may_send() {
        let mut all = UidSet::new();
        all.insert_range(0, u32::MAX);
        let first: Vec<String> = all
            .chunks_desc(500)
            .take(2)
            .map(|c| c.to_imap().unwrap())
            .collect();
        assert_eq!(first, ["4294966796:4294967295", "4294966296:4294966795"]);
        assert_eq!(
            all.chunks_desc(u32::MAX)
                .map(|c| c.len())
                .collect::<Vec<_>>(),
            [u64::from(u32::MAX), 1]
        );
        assert_eq!(
            all.clamp(UidRange {
                first: 30,
                last: 10
            })
            .len(),
            0
        );
    }
}
