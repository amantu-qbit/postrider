// Generated from crates/types by `npm run gen`. Do not edit.
/* eslint-disable */

export type Account = { id: AccountId, email: string, 
/**
 * What the user calls it, e.g. "Work". Defaults to the address.
 */
name: string, 
/**
 * Hex colour used wherever accounts are mixed.
 */
color: string, config: AccountConfig, 
/**
 * Outgoing mail has a password of its own.
 */
own_smtp_password: boolean, caps: ProviderCaps, 
/**
 * If not, its mail stays on this device but is neither updated nor shown in the views that cover
 * all accounts, and what it still has to send waits.
 */
enabled: boolean, position: number, identities: Array<Identity>, 
/**
 * Messages, drafts and unsent mail that exist nowhere else. The UI names the number before
 * the account is removed.
 */
only_here: number, 
/**
 * Certificates the user accepted for its servers although nobody vouches for them.
 */
certificate_exceptions: Array<CertificateProblem>, };

export type AccountConfig = { incoming: Incoming, outgoing: Outgoing, 
/**
 * ManageSieve, for filters and the vacation responder on IMAP servers.
 */
sieve: ServerConfig | null, sign_in: SignIn, };

/**
 * For a report that the user may send to somebody: except for `last_error`, nothing in here tells
 * who they are or which servers they use.
 */
export type AccountDiagnostics = { account_id: AccountId, 
/**
 * "imap", "pop3", "jmap", "graph" or "ews".
 */
protocol: string, connected: boolean, 
/**
 * The server announces changes at this moment, which is more than being able to.
 */
push: boolean, 
/**
 * Version and cipher, e.g. "TLSv1.3 TLS13_AES_256_GCM_SHA384". `None` while nothing is
 * connected.
 */
tls: string | null, caps: ProviderCaps, last_sync: number | null, last_error: ApiError | null, };

export type AccountId = number;

export type AccountRef = { account_id: AccountId, };

export type Action = { "type": "archive" } | { "type": "move_to_inbox" } | { "type": "trash" } | { "type": "delete_forever" } | { "type": "junk" } | { "type": "not_junk" } | { "type": "mark_read" } | { "type": "mark_unread" } | { "type": "star" } | { "type": "unstar" } | { "type": "important" } | { "type": "not_important" } | { "type": "move", mailbox_id: MailboxId, } | { "type": "add_label", mailbox_id: MailboxId, } | { "type": "remove_label", mailbox_id: MailboxId, } | { "type": "mute" } | { "type": "unmute" } | { "type": "snooze", until: number, } | { "type": "unsnooze" } | { "type": "set_category", category: Category, always: boolean, };

/**
 * A user action that can be undone.
 */
export type ActionId = number;

export type ActionReq = { target: Target, action: Action, };

export type ActionRes = { 
/**
 * For `actions.undo`. `None` if there is nothing to undo.
 */
undo: ActionId | null, 
/**
 * Conversations changed.
 */
count: number, 
/**
 * It has worked only for some of them, and this is what stopped it. The rest is as it was.
 */
error: ApiError | null, };

export type AddAccountReq = { email: string, 
/**
 * What the user calls the account. Empty: its address.
 */
name: string, 
/**
 * The name others see, for the first identity.
 */
display_name: string, 
/**
 * `None`: one that no other account has.
 */
color: string | null, config: AccountConfig, 
/**
 * Whatever `config.sign_in` asks for. Unused with OAuth.
 */
password: Secret | null, 
/**
 * Separate SMTP password, for the rare server that needs one.
 */
smtp_password: Secret | null, 
/**
 * From a finished `accounts.oauth_start`.
 */
oauth_flow: string | null, };

export type AddCalendarServerReq = { 
/**
 * What the user calls it. Empty: the name of the server.
 */
name: string, 
/**
 * `https://…`, or only the name of a server.
 */
url: string, username: string, password: Secret, };

export type Address = { name: string | null, 
/**
 * Domain part lower-cased, local part as written. Unicode, not punycode.
 */
email: string, };

export type AfterArchive = "list" | "newer" | "older";

/**
 * The error shape the UI receives, from every RPC and in events. Not for logs; see
 * [`Error::detail`].
 */
export type ApiError = { kind: ErrorKind, 
/**
 * What happened, in words for the user. One sentence has no full stop, so that the UI can go on
 * after it; several are written as usual.
 */
message: string, 
/**
 * What the server said about it.
 */
detail?: string, 
/**
 * With `Certificate`. If it is missing then, not even an exception would help.
 */
certificate?: CertificateProblem, server?: ServerPart, };

/**
 * Pushed to the UI. Events say what became stale; the UI fetches what it currently shows.
 */
export type AppEvent = { "type": "threads_changed", account_id: AccountId, mailbox_ids: Array<MailboxId>, thread_ids: Array<ThreadId> | null, } | { "type": "counts", counts: Array<MailboxCount>, tabs: Array<TabCount>, } | { "type": "coverage_changed", account_id: AccountId, error: ApiError | null, } | { "type": "mailboxes_changed" } | { "type": "accounts_changed" } | { "type": "settings_changed" } | { "type": "contacts_changed" } | { "type": "calendars_changed" } | { "type": "events_changed" } | { "type": "event_failed", title: string, error: ApiError, } | { "type": "event_conflict", event_id: EventId, title: string, } | { "type": "sync", status: SyncStatus, } | { "type": "notify", kind: NotifyKind, account_id: AccountId, thread_id: ThreadId, title: string, body: string, more: number, sound: boolean, } | { "type": "remind", event: EventRef, title: string, body: string, sound: boolean, } | { "type": "outbox", item: OutboxItem, } | { "type": "draft_changed", draft_id: DraftId, gone: boolean, } | { "type": "keys_changed" } | { "type": "body_ready", message_id: MessageId, } | { "type": "oauth", flow: string, error: ApiError | null, } | { "type": "export_progress", done: number, total: number, waits: Waits | null, } | { "type": "import_progress", done: number, total: number, waits: Waits | null, } | { "type": "action_failed", account_id: AccountId, action: Action, thread_ids: Array<ThreadId>, error: ApiError, } | { "type": "locked" } | { "type": "unlocked" } | { "type": "open_thread", thread_id: ThreadId, } | { "type": "open_event", event: EventRef, } | { "type": "open_composer", from: ComposeFrom, } | { "type": "follow_link", href: string, } | { "type": "focus" };

export type AttachReq = { draft_id: DraftId, source: AttachSource, 
/**
 * Place it in the text instead of listing it.
 */
inline: boolean, };

export type AttachSource = { "type": "path", path: string, } | { "type": "bytes", name: string, mime: string, base64: string, } | { "type": "part", message_id: MessageId, part: string, };

/**
 * A message that is attached to another one: forwarded as a file, returned by a server, or part of a digest.
 */
export type AttachedMessage = { 
/**
 * It is in no mailbox. This id is made up, and good for `messages.body`, `attachments.open` and
 * `attachments.save` until the program ends.
 */
id: MessageId, 
/**
 * As the message says it. Whoever has attached it could have written anything.
 */
from: Array<Address>, to: Array<Address>, cc: Array<Address>, subject: string, date: number | null, };

export type Attachment = { message_id: MessageId, part: string, name: string, mime: string, size: number, 
/**
 * Already downloaded.
 */
local: boolean, 
/**
 * Programs, scripts, disk images, macro documents. Chooses the icon; whether to warn is
 * decided by `attachments.open`.
 */
dangerous: boolean, 
/**
 * Shown inside the message, too.
 */
inline: boolean, 
/**
 * Where the UI can load it from, if it is a picture a webview can show.
 */
preview_url: string | null, };

/**
 * How to prove who we are. `Auto` picks the strongest mechanism the server offers that fits the
 * credential, and never sends a password in clear text over an unencrypted connection.
 */
export type AuthMethod = "auto" | "plain" | "login" | "cram_md5" | "scram_sha1" | "scram_sha256" | "o_auth2";

/**
 * What the account's own server concluded about the sender. All `None` means "not checked", which
 * is not the same as "passed".
 */
export type AuthVerdict = { spf: boolean | null, dkim: boolean | null, dmarc: boolean | null, 
/**
 * Domains that signed or sent the message.
 */
signed_by: string | null, mailed_by: string | null, };

/**
 * New mail from a blocked sender goes to Junk without a notification. `@domain` means exactly that
 * domain, not those below it. The same decision as in [`Contact`], which `ContactsChanged` reports.
 */
export type BlockSenderReq = { sender: string, blocked: boolean, };

export type BodyLink = { 
/**
 * `http:`, `https:` or `mailto:`; nothing else survives sanitising.
 */
url: string, 
/**
 * What the user sees, to detect links that lie about where they go.
 */
text: string, };

export type BodyReq = { message_id: MessageId, 
/**
 * Load remote images this once, whatever the settings say.
 */
load_images: boolean, };

/**
 * Everything the UI needs to draw its first frame.
 */
export type Bootstrap = { version: string, platform: Platform, 
/**
 * Prefix for attachment and image URLs, without a trailing slash.
 */
resource_base: string, 
/**
 * Unless it is `Open`, everything below is empty.
 */
store: StoreState, 
/**
 * The user has set a passphrase, so locking is possible.
 */
passphrase_set: boolean, accounts: Array<Account>, mailboxes: Array<Mailbox>, settings: Settings, sync: Array<SyncStatus>, templates: Array<Template>, tabs: Array<TabCount>, 
/**
 * Same as `outbox.list`: what is on its way, and what the user still has to deal with.
 */
outbox: Array<OutboxItem>, };

export type BridgePort = { port: number, tls: TlsMode, };

/**
 * What answers on this computer where Proton Mail Bridge usually does.
 */
export type BridgeSearch = { 
/**
 * Where Bridge hands out mail. `None` if it was not found.
 */
imap: BridgePort | null, 
/**
 * Where the same Bridge takes mail for sending.
 */
smtp: BridgePort | null, 
/**
 * Its certificate, unless something vouches for it or it was accepted before. Bridge makes one itself.
 */
certificate: CertificateProblem | null, 
/**
 * Another program is where Bridge was expected. Only if Bridge was not found.
 */
other: LocalProgram | null, };

export type Calendar = { id: CalendarId, source_id: CalendarSourceId, name: string, 
/**
 * Hex colour, from the server unless the user has chosen another one.
 */
color: string, 
/**
 * Its events are shown and announced.
 */
visible: boolean, 
/**
 * If not, its events can only be looked at.
 */
writable: boolean, 
/**
 * New events go here. There is exactly one, if there is any that can be written to.
 */
is_default: boolean, 
/**
 * The server tells guests about changes by itself.
 */
schedules: boolean, };

/**
 * How the calendars of a mail account can be reached.
 */
export type CalendarAccess = { "type": "ready" } | { "type": "elsewhere", host: string, } | { "type": "browser", provider: OAuthProvider, 
/**
 * If not, a client id has to be entered in the settings first.
 */
available: boolean, } | { "type": "unknown" } | { "type": "none", reason: string, };

export type CalendarId = number;

/**
 * The calendars of a mail account that could be shown.
 */
export type CalendarOffer = { account_id: AccountId, 
/**
 * The address of the account.
 */
name: string, access: CalendarAccess, };

/**
 * A mail account whose calendars are shown, or a server that was added for its calendars alone.
 */
export type CalendarSource = { id: CalendarSourceId, 
/**
 * `None` for a server that was added by itself.
 */
account_id: AccountId | null, 
/**
 * The address of the account, or what the user calls the server.
 */
name: string, 
/**
 * Where the calendars are, e.g. `caldav.example.com`.
 */
host: string, syncing: boolean, 
/**
 * Why nothing new comes from there at the moment. It is tried again without being asked, but
 * for `Auth` the user has to do something.
 */
error: ApiError | null, last_sync: number | null, };

/**
 * Where calendars come from: a mail account, or a server that has only those.
 */
export type CalendarSourceId = number;

export type CalendarSourceRef = { source_id: CalendarSourceId, };

/**
 * Everything the side of the calendar shows.
 */
export type Calendars = { 
/**
 * In the order in which they were added.
 */
sources: Array<CalendarSource>, 
/**
 * By source, and there in the order of the server.
 */
calendars: Array<Calendar>, 
/**
 * Mail accounts whose calendars are not shown.
 */
offers: Array<CalendarOffer>, };

export type Candidate = { config: AccountConfig, 
/**
 * e.g. "IMAP · imap.example.com"
 */
label: string, source: DiscoverySource, 
/**
 * OAuth is possible but no client id is configured for this provider.
 */
needs_client_id: boolean, 
/**
 * What to know before signing in, e.g. that IMAP has to be switched on first.
 */
hint: string | null, 
/**
 * Page where the user can create the app password or token, or enable access.
 */
help_url: string | null, 
/**
 * Hosts outside the domain of the address that nothing authenticated vouches for. The UI
 * names them and asks before a password goes there. Usually empty.
 */
unverified_hosts: Array<string>, };

/**
 * Inbox tabs. Assigned on this device by local rules; nothing leaves the machine to compute them.
 */
export type Category = "primary" | "social" | "promotions" | "updates" | "forums";

/**
 * Facts about a certificate that failed verification, so the user can decide about an exception.
 */
export type CertificateProblem = { host: string, port: number, 
/**
 * Lower-case hex SHA-256 of the DER leaf certificate. An exception pins exactly this value.
 */
sha256: string, subject: string, issuer: string, not_after: number, 
/**
 * Human-readable reason, e.g. "self-signed certificate". In our words; `subject` and `issuer`
 * are the words of whoever answered.
 */
reason: string, 
/**
 * An exception can be made. The engine decides: never for providers we know, nor for a server
 * that had a valid certificate before, unless it is the same key and has only expired. `pr-net`
 * leaves it `false`.
 */
can_trust: boolean, };

/**
 * What a new composer starts from.
 */
export type ComposeFrom = { "type": "blank", account_id: AccountId | null, } | { "type": "reply", message_id: MessageId, all: boolean, } | { "type": "forward", message_id: MessageId, as_attachment: boolean, } | { "type": "edit_as_new", message_id: MessageId, } | { "type": "continue", message_id: MessageId, } | { "type": "mailto", url: string, } | { "type": "template", template_id: TemplateId, };

export type ComposeReq = { from: ComposeFrom, };

export type ConnectCalendarsReq = { account_id: AccountId, 
/**
 * The user has seen that the password of the account goes to this server as well. Without it, a
 * server that is not the one of the mail is not signed in to.
 */
confirmed_host: string | null, 
/**
 * From a finished `calendars.oauth_start`, where `access` is `Browser`.
 */
oauth_flow: string | null, };

export type Contact = { 
/**
 * 0 when creating.
 */
id: ContactId, name: string, email: string, 
/**
 * Messages exchanged; drives the order of suggestions.
 */
frequency: number, last_contact: number | null, 
/**
 * Added by the user rather than collected from mail.
 */
saved: boolean, 
/**
 * The same decisions as in `senders.*`, for exactly this address.
 */
allow_images: boolean, blocked: boolean, category: Category | null, };

export type ContactId = number;

export type ContactKind = "all" | "saved" | "blocked";

export type ContactListReq = { 
/**
 * Matches the beginning of words in names and addresses. Empty: everybody.
 */
text: string, kind: ContactKind, offset: number, limit: number, };

/**
 * Ordered by name, those without one by address.
 */
export type ContactPage = { items: Array<Contact>, total: number, };

export type ContactQuery = { text: string, limit: number, };

export type ContactRef = { contact_id: ContactId, };

/**
 * How much of a view is on this device.
 */
export type Coverage = "complete" | "loading" | "partial";

export type CreateMailboxReq = { account_id: AccountId, name: string, parent_id: MailboxId | null, kind: MailboxKind, color: string | null, };

export type CryptoScheme = "open_pgp" | "smime";

export type DeleteEventReq = { event: EventRef, scope: EventScope, };

export type Density = "comfortable" | "default" | "compact";

export type DetachReq = { draft_id: DraftId, attachment_id: string, };

export type Diagnostics = { version: string, uptime_secs: number, 
/**
 * What this process occupies in memory, without the webview's own processes. On Linux a library that several
 * programs use counts in part.
 */
memory_bytes: number, database_bytes: number, files_bytes: number, messages: number, threads: number, queued_operations: number, 
/**
 * What was wrong with the data on this device, for a developer. It is checked some minutes after
 * the start if the program had ended unexpectedly.
 */
problems: Array<string>, accounts: Array<AccountDiagnostics>, };

export type DiscoverReq = { email: string, };

export type Discovery = { 
/**
 * "Google", "Fastmail", … or the domain if the provider is unknown.
 */
provider: string, 
/**
 * Best first. Empty if nothing was found, in which case the UI offers manual setup.
 */
candidates: Array<Candidate>, };

export type DiscoverySource = "built_in" | "provider" | "isp_database" | "dns" | "jmap_well_known" | "autodiscover" | "guess";

export type Draft = { 
/**
 * Reserved by `compose.start`, so files can be attached at once. Nothing else exists of it
 * until the first save.
 */
id: DraftId, 
/**
 * Changes with every stored version, also with those from other devices. Hand back what you
 * got; 0 until saved for the first time.
 */
rev: number, 
/**
 * Follows from the identity. When it changes, the draft keeps its id and its files, the copy
 * on the old server goes, and the conversation can become another one, see
 * `SaveDraftRes::thread_id`.
 */
account_id: AccountId, identity_id: IdentityId, 
/**
 * Message being answered or forwarded.
 */
related: MessageId | null, thread_id: ThreadId | null, kind: DraftKind, to: Array<Address>, cc: Array<Address>, bcc: Array<Address>, subject: string, 
/**
 * What the user writes, without the quoted original.
 *
 * `compose.start` begins it with an empty line to write on, `<div><br></div>`. If there is a
 * signature, a second one follows, which keeps it apart from the text, and then the signature
 * as `<div class="pr-signature">`. The UI replaces that element when the sender changes, and
 * sending adds nothing. A picture that is not loaded, because it is on some server, is
 * `<img class="pr-blocked" data-src="https://…">` here and in `quote_html`; an editor has to
 * leave that alone, and it is sent as an ordinary picture.
 */
html: string, 
/**
 * The original message, sanitised. Appended when sending unless the user removed it.
 */
quote_html: string | null, 
/**
 * The original was encrypted. While the draft holds the quote, or passages of it in `html`, it
 * is neither uploaded nor sent in clear: `compose.send` with `encrypt: false` fails with
 * `Crypto`, and the UI offers to remove the quote. The engine keeps this with the draft and
 * does not believe the caller.
 */
quote_encrypted: boolean, plain_text: boolean, attachments: Array<DraftAttachment>, sign: boolean, encrypt: boolean, scheme: CryptoScheme, 
/**
 * The user has chosen these three. Otherwise the UI goes on adapting them to the identity and
 * the recipients, also after the draft was opened again.
 */
crypto_chosen: boolean, request_receipt: boolean, high_priority: boolean, 
/**
 * `false` while it exists only on this device: not uploaded yet, or not allowed to be,
 * because it is meant to be encrypted and there is no key of the user's own.
 */
on_server: boolean, updated_at: number, };

export type DraftAttachment = { id: string, name: string, mime: string, size: number, 
/**
 * Set for pictures placed in the text; referenced as `cid:<value>` from `html`.
 */
content_id: string | null, 
/**
 * Where the UI can load it from, if it is a picture a webview can show.
 */
preview_url: string | null, 
/**
 * It came from an encrypted message. While the draft holds it, nothing of the draft is
 * uploaded in clear, and sending it in clear takes `SendReq::reveal_files`.
 */
was_encrypted: boolean, };

export type DraftId = number;

export type DraftKind = "new" | "reply" | "reply_all" | "forward";

export type DraftRef = { draft_id: DraftId, };

/**
 * Used by methods without parameters or result.
 */
export type Empty = Record<symbol, never>;

/**
 * What went wrong, in terms the engine can act on.
 *
 * The engine decides between "retry later", "ask the user" and "give up" from the kind alone, so
 * protocol crates must map server responses precisely. When unsure, prefer `Protocol`.
 */
export type ErrorKind = "auth" | "network" | "timeout" | "certificate" | "tls_required" | "rate_limited" | "quota" | "not_found" | "permission" | "unsupported" | "state_expired" | "uncertain" | "protocol" | "invalid" | "conflict" | "locked" | "crypto" | "storage" | "cancelled" | "internal";

/**
 * Everything about one time at which an event takes place.
 */
export type EventDetail = { event_id: EventId, instance: number | null, calendar_id: CalendarId, fields: EventFields, status: EventStatus, organizer: Address | null, attendees: Array<InviteAttendee>, my_response: InviteResponse | null, 
/**
 * The calendar can be written to, and nobody else has invited the user.
 */
can_edit: boolean, 
/**
 * The calendar can be written to.
 */
can_delete: boolean, state: EventState, 
/**
 * With `state: Conflict`: what the event is like on the server. `None`: it was deleted there.
 */
theirs: EventFields | null, 
/**
 * Why the change has not arrived at the server.
 */
error: ApiError | null, };

/**
 * What the user can fill in.
 */
export type EventFields = { title: string, location: string, 
/**
 * Plain text.
 */
description: string, 
/**
 * A web page, or empty.
 */
url: string, start: number, 
/**
 * For whole days as in [`Invite`]: midnight UTC of the last day.
 */
end: number, all_day: boolean, 
/**
 * The time zone it was planned in, such as `Europe/Berlin`. The same event keeps its time there when
 * clocks are changed. `None`: wherever the user is.
 */
zone: string | null, repeat: Repeat, 
/**
 * Minutes before it begins, at most ten. Negative: after that.
 */
reminders: Array<number>, busy: boolean, private: boolean, };

/**
 * An event with all its repetitions.
 */
export type EventId = number;

export type EventListReq = { 
/**
 * Everything that takes place between these two, or in part. At most 400 days.
 */
from: number, until: number, 
/**
 * Only events with all of these words. Empty: all.
 */
search: string, };

export type EventPage = { 
/**
 * By beginning; whole days first.
 */
events: Array<Occurrence>, 
/**
 * There are more than can be shown.
 */
truncated: boolean, };

export type EventRef = { event_id: EventId, 
/**
 * See [`Occurrence::instance`].
 */
instance: number | null, };

export type EventSaved = { event: EventRef, 
/**
 * For `events.undo`, for some minutes.
 */
undo: number | null, };

export type EventScope = "this" | "all";

export type EventState = "synced" | "waiting" | "conflict";

export type EventStatus = "confirmed" | "tentative" | "cancelled";

/**
 * File chosen by the user.
 */
export type ExportContactsReq = { kind: ContactKind, path: string, };

export type ExportKeyReq = { fingerprint: string, private: boolean, 
/**
 * Protects an exported private key. Required when `private` is set.
 */
password: Secret | null, 
/**
 * File to write. Required when `private` is set: a private key never passes through the UI.
 */
path: string | null, };

/**
 * Armored key or certificate, unless it went to a file.
 */
export type ExportKeyRes = { data: string | null, };

export type ExportMailboxReq = { account_id: AccountId, 
/**
 * `None` exports the whole account.
 */
mailbox_id: MailboxId | null, 
/**
 * Folder chosen by the user.
 */
path: string, };

export type ExportReq = { message_id: MessageId, path: string | null, };

/**
 * Ports that the user has typed. Without one, the usual ones are tried.
 */
export type FindBridgeReq = { imap_port: number | null, smtp_port: number | null, };

export type ForgetSearchReq = { 
/**
 * As it was offered. `None`: everything that was searched for until now.
 */
query: string | null, };

/**
 * Always OpenPGP. S/MIME certificates come from an authority and are imported.
 */
export type GenerateKeyReq = { identity_id: IdentityId, expires_days: number | null, };

export type Identity = { 
/**
 * 0 when creating.
 */
id: IdentityId, account_id: AccountId, name: string, email: string, reply_to: string | null, signature_html: string, is_default: boolean, 
/**
 * Fingerprint of the OpenPGP key used for signing.
 */
pgp_key: string | null, 
/**
 * Fingerprint of the S/MIME certificate used for signing.
 */
smime_cert: string | null, sign_by_default: boolean, encrypt_when_possible: boolean, };

export type IdentityId = number;

export type IdentityRef = { identity_id: IdentityId, };

/**
 * One of `text` and `path`.
 */
export type ImportKeyReq = { 
/**
 * Armored key or certificate the user pasted.
 */
text: Secret | null, 
/**
 * Key, certificate or PKCS #12 file the user chose.
 */
path: string | null, password: Secret | null, };

/**
 * `skipped`: keys in the file that are damaged or of a kind we cannot use.
 */
export type ImportKeyRes = { keys: Array<Key>, skipped: number, };

export type ImportMailReq = { 
/**
 * A folder or label the messages are put into. A drop box takes them as well.
 */
mailbox_id: MailboxId, 
/**
 * Chosen by the user: mbox files, as nearly every mail program writes them, and `.eml` files with one
 * message each. What is in a file decides, not its name.
 */
paths: Array<string>, };

/**
 * Messages are counted, not conversations.
 */
export type ImportMailRes = { imported: number, 
/**
 * Were in the mailbox already. So the same files can be imported again, for example after it was
 * interrupted.
 */
present: number, 
/**
 * Neither. `reason` is a sentence about the first of them.
 */
refused: number, reason: string | null, };

export type ImportReq = { path: string, };

export type ImportRes = { imported: number, skipped: number, };

export type Incoming = { "protocol": "imap", server: ServerConfig, } | { "protocol": "pop3", server: ServerConfig, 
/**
 * Days to keep a downloaded message on the server. `None` keeps it until it is deleted
 * here, `Some(0)` removes it right after download.
 */
keep_days: number | null, } | { "protocol": "jmap", 
/**
 * The session resource, e.g. `https://api.fastmail.com/jmap/session`.
 */
session_url: string, username: string, } | { "protocol": "graph" } | { "protocol": "ews", 
/**
 * e.g. `https://mail.example.com/EWS/Exchange.asmx`
 */
url: string, username: string, };

export type Invite = { method: string, uid: string, 
/**
 * The calendar part, for `attachments.open`: hands the event to the user's calendar.
 */
part: string | null, title: string, start: number, end: number | null, 
/**
 * `start` is then midnight UTC of the first day and `end` midnight UTC of the last day,
 * inclusive. Format both in UTC, or the day is wrong west of Greenwich.
 */
all_day: boolean, location: string | null, description: string | null, organizer: Address | null, attendees: Array<InviteAttendee>, 
/**
 * e.g. "Weekly on Monday". When such an event ends is not worked out, so it is never over.
 */
recurrence: string | null, 
/**
 * The user's own answer so far.
 */
my_response: InviteResponse | null, 
/**
 * The event is in one of the user's calendars.
 */
in_calendar: EventRef | null, };

export type InviteAttendee = { address: Address, response: InviteResponse | null, };

export type InviteResponse = "accepted" | "tentative" | "declined";

/**
 * An OpenPGP key or S/MIME certificate.
 */
export type Key = { scheme: CryptoScheme, fingerprint: string, user_ids: Array<string>, emails: Array<string>, 
/**
 * We hold the private part, so it can sign and decrypt.
 */
private: boolean, created: number, expires: number | null, revoked: boolean, algorithm: string, trust: KeyTrust, source: KeySource, 
/**
 * S/MIME: issuing authority.
 */
issuer: string | null, 
/**
 * S/MIME: whether that authority is one of those everybody trusts.
 */
issuer_trusted: boolean | null, 
/**
 * Mail to at least one of its addresses is encrypted with it, if the user wants encryption. Of
 * several keys for one address only one is used.
 */
in_use: boolean, };

/**
 * `None`: it does not expire.
 */
export type KeyExpiryReq = { fingerprint: string, expires: number | null, };

export type KeyRef = { fingerprint: string, };

export type KeySource = "own" | "imported" | "autocrypt" | "wkd" | "message";

export type KeyTrust = "unverified" | "verified" | "rejected";

export type ListReq = { view: View, offset: number, limit: number, 
/**
 * For showing what a filter finds while it is being written: only from this device, and the
 * query is not remembered.
 */
preview?: boolean, };

export type LocalProgram = { port: number, 
/**
 * Only for programs we know.
 */
name: string | null, };

export type LookupKeyReq = { email: string, };

export type Mailbox = { id: MailboxId, account_id: AccountId, parent_id: MailboxId | null, name: string, role: MailboxRole | null, kind: MailboxKind, color: string | null, 
/**
 * In the order of the server, or by name where it has none.
 */
position: number, hidden: boolean, 
/**
 * Whether its messages are kept on this device. If not, opening it asks the server, searching
 * finds its mail only there, and it has no counts.
 */
synced: boolean, selectable: boolean, can_rename: boolean, can_delete: boolean, 
/**
 * Conversations, not messages: what the list will show.
 */
total: number, unread: number, };

export type MailboxCount = { mailbox_id: MailboxId, total: number, unread: number, };

export type MailboxId = number;

export type MailboxKind = "folder" | "label";

export type MailboxRef = { mailbox_id: MailboxId, };

/**
 * What a mailbox is for (RFC 6154 special use, extended).
 */
export type MailboxRole = "inbox" | "archive" | "drafts" | "sent" | "trash" | "junk" | "all" | "flagged" | "important";

export type Message = { id: MessageId, thread_id: ThreadId, account_id: AccountId, from: Address, 
/**
 * The other authors, if `From` names several. That is rare, and a way to stand next to somebody
 * the user knows, so the UI shows all of them. `ThreadRow::people` has them, too.
 */
also_from: Array<Address>, 
/**
 * Set if someone else sent it on behalf of `from`.
 */
sender: Address | null, reply_to: Array<Address>, to: Array<Address>, cc: Array<Address>, bcc: Array<Address>, date: number, subject: string, snippet: string, unread: boolean, starred: boolean, answered: boolean, forwarded: boolean, 
/**
 * Sent by one of the user's own identities.
 */
outgoing: boolean, size: number, mailbox_ids: Array<MailboxId>, attachments: Array<Attachment>, auth: AuthVerdict, warnings: Array<Warning>, security: Security, unsubscribe: Unsubscribe | null, invite: Invite | null, 
/**
 * Who would get a read receipt, while that is for the user to decide: the sender has asked for
 * one, none was sent, and the settings say `Ask`. Or they say `Always` and the engine does not
 * send it by itself, because it would go to somebody else than the sender, the sender may be
 * forged, or the message is junk.
 */
receipt_to: string | null, 
/**
 * The text is on this device already.
 */
body_ready: boolean, 
/**
 * Set from the moment `compose.send` returns until the message is known to be in Sent:
 * within the undo period, scheduled, waiting, failed or uncertain. Until then it is read
 * like any other message. The copy found in Sent takes over this row.
 */
outbox: OutboxItem | null, };

export type MessageBody = { message_id: MessageId, 
/**
 * The subject inside the encryption, if the message has one there. Shown instead of the outer
 * one, which then says nothing.
 */
subject: string | null, 
/**
 * Sanitised HTML fragment for a sandboxed frame. Plain text arrives converted, with links
 * and quotes marked up. Quoted history is wrapped in `<details class="pr-quote">`.
 *
 * No real web address appears in it. A webview may look up or connect to the host of a link
 * on its own, which tells the sender that the message was read. Links are numbered instead:
 * `href="pr-link:<message_id>/<index into links>"`, with the real address as `title`.
 */
html: string, links: Array<BodyLink>, 
/**
 * The message has no styling of its own and can follow the app's theme.
 */
plain: boolean, blocked_images: number, blocked_trackers: number, images_loaded: boolean, 
/**
 * Very long text was cut; `messages.source` has everything.
 */
truncated: boolean, 
/**
 * Final, now that the message has been decrypted and its signature checked.
 */
security: Security, attachments: Array<Attachment>, invite: Invite | null, };

export type MessageId = number;

export type MessageRef = { message_id: MessageId, };

/**
 * Only the time, as when it is dragged. All other fields stay.
 */
export type MoveEventReq = { event: EventRef, start: number, end: number, all_day: boolean, scope: EventScope, };

export type NotificationMode = "all" | "primary" | "off";

export type NotifyKind = "new_mail" | "snooze_ended" | "send_failed";

export type OAuthClient = { provider: OAuthProvider, client_id: string, 
/**
 * Google issues a "secret" for desktop apps that is not actually confidential.
 */
client_secret: string | null, };

export type OAuthFlowRef = { flow: string, };

/**
 * Whose OAuth endpoints and client id to use.
 */
export type OAuthProvider = { "type": "google" } | { "type": "microsoft" } | { "type": "yahoo" } | { "type": "fastmail" } | { "type": "custom", issuer: string, };

/**
 * A provider that signs its users in through the browser.
 */
export type OAuthProviderInfo = { provider: OAuthProvider, name: string, 
/**
 * There is a client id for it, from this build or from the user. Without one the UI offers other
 * ways to sign in first, and then asks for one.
 */
available: boolean, 
/**
 * What someone who registers a client id of their own has to enter as the address to return to.
 * `None`: nothing.
 */
redirect_uri: string | null, 
/**
 * Where to register one.
 */
guide_url: string | null, };

export type OAuthStartReq = { email: string, 
/**
 * Decides provider, endpoints and scopes: Microsoft, for one, issues a token either for
 * Graph or for IMAP and SMTP.
 */
config: AccountConfig, };

export type OAuthStartRes = { flow: string, 
/**
 * Already opened in the browser; shown so the user can copy it.
 */
auth_url: string, };

/**
 * One time at which an event takes place.
 */
export type Occurrence = { event_id: EventId, 
/**
 * Which one of a series: when it would begin if it had never been moved. `None` if it does not
 * repeat.
 */
instance: number | null, calendar_id: CalendarId, title: string, location: string, start: number, 
/**
 * For whole days as in [`Invite`]: midnight UTC of the last day.
 */
end: number, all_day: boolean, status: EventStatus, busy: boolean, 
/**
 * The user has been invited and has not said yes.
 */
my_response: InviteResponse | null, 
/**
 * Somebody else has invited the user, so the time is not theirs to change.
 */
invited: boolean, state: EventState, };

export type OpenAttachmentReq = { message_id: MessageId, part: string, 
/**
 * The user has seen the warning and wants to open it.
 */
confirmed: boolean, };

export type OpenAttachmentRes = { 
/**
 * Another program has it.
 */
opened: boolean, 
/**
 * Set when it was not opened because it can run programs.
 */
warning: string | null, 
/**
 * Set if it is a message. The interface shows it, so nothing else was opened.
 */
message: AttachedMessage | null, };

export type OpenUrlReq = { url: string, 
/**
 * The text the user clicked, to detect links that lie about where they go.
 */
text: string | null, 
/**
 * The message with the link in it. A sender who was confirmed by the user's own server may show
 * their own address although the link leads to the service that has sent it for them.
 */
message_id: MessageId | null, 
/**
 * The user has seen the warning and wants to go there.
 */
confirmed: boolean, };

export type OpenUrlRes = { opened: boolean, 
/**
 * Set when the link was not opened because it looks deceptive.
 */
warning: string | null, 
/**
 * The real destination in ASCII, so that look-alike letters show up as `xn--`.
 */
host: string, };

export type OutboxId = number;

export type OutboxItem = { id: OutboxId, account_id: AccountId, thread_id: ThreadId, to: Array<Address>, subject: string, state: OutboxState, send_at: number, attempts: number, error: ApiError | null, rejected: Array<RejectedRecipient>, };

export type OutboxRef = { outbox_id: OutboxId, };

export type OutboxState = "scheduled" | "sending" | "sent" | "waiting" | "failed" | "uncertain" | "cancelled";

export type Outgoing = { "protocol": "smtp", server: ServerConfig, } | { "protocol": "same_as_incoming" };

export type Platform = "linux" | "macos" | "windows" | "web";

export type PrepareQuitReq = { wait_secs: number, };

/**
 * What the connected server can do. Known after [`MailProvider::verify`].
 */
export type ProviderCaps = { 
/**
 * A message can be in several mailboxes at once (Google, JMAP).
 */
multi_mailbox: boolean, 
/**
 * Custom keywords can be stored, so labels sync.
 */
keywords: boolean, 
/**
 * The server tells us about changes without polling.
 */
push: boolean, server_search: boolean, 
/**
 * The provider assigns thread ids.
 */
server_threads: boolean, quota: boolean, 
/**
 * The provider can send mail itself.
 */
submission: boolean, 
/**
 * The server stores a copy of submitted mail in Sent on its own.
 */
auto_saves_sent: boolean, vacation: boolean, create_mailboxes: boolean, 
/**
 * The server is a drop box (POP3) and the store the only lasting copy. `sync` never reports a
 * removal, and mail whose raw form is not stored whole is never discarded or evicted.
 */
drop_box: boolean, 
/**
 * Names of notable protocol features, for the diagnostics page.
 */
features: Array<string>, };

export type ProxyKind = "http" | "socks5";

/**
 * With a proxy every connection goes through it: to mail servers, for pictures, keys, discovery
 * and signing in. If it does not work, nothing does.
 */
export type ProxySettings = { kind: ProxyKind, host: string, port: number, 
/**
 * `None`: it wants no login, and a stored password is deleted.
 */
username: string | null, 
/**
 * Only on the way to the engine, which keeps it in the vault. In answers it is always
 * `None`, and sending `None` leaves the stored one as it is. `Invalid` if there is none.
 */
password: Secret | null, };

export type Quota = { used: number, limit: number, };

export type ReadingPane = "off" | "right" | "bottom";

export type ReceiptPolicy = "ask" | "never" | "always";

/**
 * Whether encrypted mail can be sent to someone.
 */
export type RecipientCheck = { 
/**
 * As it was asked for.
 */
email: string, pgp: boolean, smime: boolean, 
/**
 * The key was verified by the user or comes from an authority.
 */
verified: boolean, 
/**
 * Something the user should see, e.g. that the key expired, or that another key has turned up
 * for the same address.
 */
note: string | null, };

export type RecipientCheckReq = { emails: Array<string>, 
/**
 * Encryption is wanted, or would be used if it were possible: look for missing keys. Their
 * mail providers hear of it, so do it only for addresses that are complete.
 */
lookup?: boolean, };

export type RejectedRecipient = { email: string, code: number | null, message: string, };

export type RemoteImages = "ask" | "contacts" | "always";

/**
 * All accounts, in the order they are shown.
 */
export type ReorderAccountsReq = { account_ids: Array<AccountId>, };

export type ReorderRulesReq = { rule_ids: Array<RuleId>, };

/**
 * Whether and how an event repeats.
 */
export type Repeat = { "type": "never" } | { "type": "rule" } & RepeatRule | { "type": "other", text: string, };

/**
 * The usual ways to repeat something.
 */
export type RepeatRule = { every: RepeatUnit, 
/**
 * Every so many of them, from 1 to 999.
 */
interval: number, 
/**
 * With `Week`: on these days, 1 for Monday to 7 for Sunday. Empty: on that of the beginning.
 */
weekdays: Array<number>, 
/**
 * With `Month`: on the same weekday, such as the second Tuesday, and not on the same date. The
 * fifth one is always the last.
 */
same_weekday: boolean, 
/**
 * Midnight UTC of the last possible day.
 */
until: number | null, 
/**
 * This many times in all. Not together with `until`.
 */
count: number | null, };

export type RepeatUnit = "day" | "week" | "month" | "year";

export type RespondInviteReq = { message_id: MessageId, response: InviteResponse, comment: string | null, 
/**
 * Put the event into this calendar as well. One that is in a calendar already gets the answer
 * there, and is not added a second time.
 */
calendar_id?: CalendarId, };

export type RespondInviteRes = { 
/**
 * Where the event is now, if it is in a calendar.
 */
in_calendar: EventRef | null, };

export type RevokeKeyReq = { fingerprint: string, reason: RevokeReason, };

export type RevokeReason = "compromised" | "replaced" | "retired";

export type RowAttachment = { message_id: MessageId, part: string, name: string, mime: string, dangerous: boolean, };

export type RowPerson = { 
/**
 * Short name; "me" for the user.
 */
name: string, email: string, unread: boolean, };

/**
 * A filter: a search query plus what to do with new mail that matches it.
 */
export type Rule = { 
/**
 * 0 when creating.
 */
id: RuleId, name: string, enabled: boolean, 
/**
 * `None` applies to every account. An action that names a mailbox is then left out for mail of the
 * accounts that do not have it.
 */
account_id: AccountId | null, 
/**
 * Same syntax as the search box.
 */
query: string, actions: Array<RuleAction>, 
/**
 * Do not look at later rules after this one matched.
 */
stop: boolean, position: number, 
/**
 * Also runs on the server, so it works while this device is off.
 */
on_server: boolean, 
/**
 * A remark about this filter for the user: usually why it does not run on the server.
 */
server_note: string | null, };

export type RuleAction = { "type": "archive" } | { "type": "mark_read" } | { "type": "star" } | { "type": "important" } | { "type": "add_label", mailbox_id: MailboxId, } | { "type": "move", mailbox_id: MailboxId, } | { "type": "trash" } | { "type": "never_junk" } | { "type": "set_category", category: Category, } | { "type": "forward", to: string, } | { "type": "quiet" };

export type RuleId = number;

export type RuleRef = { rule_id: RuleId, };

export type SaveAttachmentsReq = { message_id: MessageId, 
/**
 * Empty means all.
 */
parts: Array<string>, 
/**
 * Folder or, for a single part, file. `None` uses the Downloads folder.
 */
path: string | null, };

export type SaveDraftReq = { draft: Draft, 
/**
 * Save although the stored draft is newer or gone. The other version is kept as a draft of
 * its own.
 */
force: boolean, };

export type SaveDraftRes = { draft_id: DraftId, rev: number, thread_id: ThreadId, saved_at: number, 
/**
 * As in [`Draft`]. A copy that is still being uploaded counts as not there.
 */
on_server: boolean, };

export type SaveEventReq = { 
/**
 * `None` creates one.
 */
event: EventRef | null, 
/**
 * The other one if it is to be moved there.
 */
calendar_id: CalendarId, fields: EventFields, 
/**
 * What the user began with. Fields that are the same in both have not been touched, so they keep
 * what somebody else may have written into them meanwhile.
 */
was?: EventFields, 
/**
 * For a series. `All` moves the others by as much as this one, and is the only choice if `repeat`
 * has changed.
 */
scope: EventScope, };

export type SavedPaths = { paths: Array<string>, };

/**
 * A password or passphrase typed by the user. `Debug` hides it, and it is wiped when dropped.
 *
 * It is written as an empty string when serialised: no answer of the engine contains one, and a
 * request that is echoed or logged by mistake gives nothing away.
 */
export type Secret = string;

export type Security = { scheme: CryptoScheme | null, encrypted: boolean, 
/**
 * `false` when encrypted but we lack the key or decryption failed.
 */
decrypted: boolean, signature: SignatureState, 
/**
 * Who signed, as stated by the key or certificate.
 */
signer: string | null, fingerprint: string | null, 
/**
 * What went wrong, for the user.
 */
problem: string | null, 
/**
 * When it was signed, as the signature says. The UI shows it if it is far from the date of the
 * message: somebody may have sent an old one again.
 */
signed_at: number | null, };

export type SendReq = { draft: Draft, 
/**
 * `None` sends now, after the undo period.
 */
send_at: number | null, 
/**
 * Archive the conversation as well.
 */
archive: boolean, 
/**
 * The user was asked, and wants files that were encrypted (`DraftAttachment::was_encrypted`) to
 * go out readable. Without it that fails with `Crypto`. There is no such way for text: it can
 * hide things nobody sees when agreeing.
 */
reveal_files?: boolean, };

export type SendRes = { outbox_id: OutboxId, thread_id: ThreadId, 
/**
 * Until then `outbox.cancel` brings the draft back.
 */
undo_until: number, };

/**
 * Someone the user made a decision about. `@domain` stands for everyone there.
 */
export type SenderEntry = { sender: string, blocked: boolean, allow_images: boolean, };

export type ServerConfig = { host: string, port: number, tls: TlsMode, username: string, auth: AuthMethod, };

/**
 * Which of an account's servers an error is about, so the UI can mark the right field.
 */
export type ServerPart = "incoming" | "outgoing" | "filters";

/**
 * Set, change or (with `new: None`) remove the passphrase.
 */
export type SetPassphraseReq = { current: Secret | null, new: Secret | null, };

export type SetTrustReq = { fingerprint: string, trust: KeyTrust, };

export type SetVacationReq = { account_id: AccountId, vacation: Vacation, };

/**
 * Also the payload of `settings.set`: the UI always sends the complete object.
 */
export type Settings = { theme: Theme, density: Density, reading_pane: ReadingPane, 
/**
 * Group messages into conversations. When off, the store gives every message a conversation
 * of its own, so that nothing else has to know the difference.
 */
conversations: boolean, 
/**
 * Show inbox tabs.
 */
category_tabs: boolean, 
/**
 * Seconds during which sending can be undone: 0, 5, 10, 20 or 30.
 */
undo_send_secs: number, load_remote_images: RemoteImages, 
/**
 * About new mail and snoozes that are over. That a message could not be sent is always said,
 * because the user believes that it is on its way.
 */
notifications: NotificationMode, 
/**
 * Show sender and subject in notifications.
 */
notification_content: boolean, notification_sound: boolean, 
/**
 * Minutes since midnight, local time. Equal values switch quiet hours off. In between nothing is
 * announced but failed sending, that without a sound, and nothing is made up for afterwards.
 */
quiet_from: number, quiet_until: number, keyboard_shortcuts: boolean, 
/**
 * Where to go after archiving or deleting an open conversation.
 */
after_archive: AfterArchive, default_reply_all: boolean, 
/**
 * Seconds an open message stays unread; negative means never mark automatically.
 */
mark_read_after: number, 
/**
 * Days of mail whose text is kept on this device for offline use. 0 means everything.
 */
offline_days: number, close_to_tray: boolean, launch_at_login: boolean, 
/**
 * Minutes without input after which the app locks. 0 means never. Needs a passphrase.
 */
auto_lock_minutes: number, while_locked: WhileLocked, 
/**
 * Writes new messages. An answer comes from the address the message was sent to.
 */
default_account: AccountId | null, compose_plain_text: boolean, send_read_receipts: ReceiptPolicy, 
/**
 * Ask before sending something that mentions an attachment but has none.
 */
attachment_reminder: boolean, proxy: ProxySettings | null, 
/**
 * OAuth client ids entered by the user, for builds that ship without their own.
 */
oauth_clients: Array<OAuthClient>, 
/**
 * Allow looking up encryption keys of recipients at their mail provider (WKD).
 */
key_lookup: boolean, onboarding_done: boolean, 
/**
 * The last ones used while writing, newest first. Here, because they are part of what the
 * user wrote.
 */
recent_emoji: Array<string>, 
/**
 * Of the interface, as a language tag such as `pt-BR`. Empty: that of the system.
 */
language: string, 
/**
 * Which day a week begins with in the calendar.
 */
week_start: WeekStart, 
/**
 * Announce events that are about to begin. Like everything else, not during quiet hours.
 */
event_reminders: boolean, 
/**
 * Minutes before a new event begins at which to announce it. `None`: not at all.
 */
default_reminder: number | null, };

export type SettleEventReq = { event_id: EventId, 
/**
 * The user's own version goes to the server; otherwise it is given up.
 */
keep_mine: boolean, };

/**
 * What the account signs in with. The secret itself lives in the vault.
 */
export type SignIn = { "type": "password" } | { "type": "app_password" } | { "type": "api_token" } | { "type": "oauth", provider: OAuthProvider, };

export type SignatureState = "none" | "trusted" | "valid" | "mismatch" | "invalid" | "unknown_key";

/**
 * Which password outgoing mail uses.
 */
export type SmtpPassword = { "type": "same_as_incoming" } | { "type": "own", password: Secret, };

export type SourceRes = { source: string, truncated: boolean, };

export type StoreState = "open" | "locked" | "needs_passphrase" | "key_missing" | "damaged";

export type SuggestReq = { text: string, limit: number, };

export type Suggestion = { "type": "recent", query: string, } | { "type": "contact", address: Address, } | { "type": "thread", thread_id: ThreadId, subject: string, from: string, date: number, } | { "type": "label", mailbox_id: MailboxId, name: string, } | { "type": "operator", text: string, description: string, };

export type SyncNowReq = { account_id: AccountId | null, };

export type SyncPhase = "offline" | "connecting" | "syncing" | "backfilling" | "idle" | "error";

export type SyncStatus = { account_id: AccountId, state: SyncPhase, 
/**
 * While downloading older mail: that of all mailboxes of the account together. More of it may turn out to be
 * there, but `done` never starts over.
 */
done: number | null, total: number | null, error: ApiError | null, last_sync: number | null, };

/**
 * Counts of one inbox tab. Kept up to date with every change, like those of a mailbox.
 */
export type TabCount = { account_id: AccountId, category: Category, total: number, unread: number, 
/**
 * Up to three senders of unread mail, newest first.
 */
senders: Array<string>, };

/**
 * What an action applies to.
 */
export type Target = { "type": "threads", ids: Array<ThreadId>, view: View | null, } | { "type": "messages", ids: Array<MessageId>, } | { "type": "open", id: ThreadId, view: View | null, up_to: MessageId, } | { "type": "everything", view: View, up_to: MessageId, };

export type Template = { id: TemplateId, name: string, subject: string, html: string, };

export type TemplateId = number;

export type TemplateRef = { template_id: TemplateId, };

export type Theme = "system" | "light" | "dark";

export type ThreadDetail = { id: ThreadId, account_id: AccountId, 
/**
 * As in [`ThreadRow::subject`], and so is that of every message.
 */
subject: string, label_ids: Array<MailboxId>, mailbox_ids: Array<MailboxId>, starred: boolean, important: boolean, muted: boolean, snoozed_until: number | null, category: Category, 
/**
 * Oldest first. Copies of the same message in several folders appear once. Includes what is
 * still in the outbox; see `Message::outbox`.
 */
messages: Array<Message>, drafts: Array<Draft>, };

export type ThreadId = number;

export type ThreadPage = { 
/**
 * Conversations in the whole view, as far as this device knows them; see `coverage`.
 */
total: number, unread: number, items: Array<ThreadRow>, 
/**
 * Lets the UI choose between "Nothing here", "Loading" and "Only searched on this device".
 */
coverage: Coverage, 
/**
 * The newest message in the store when this page was read. For [`Target::Everything`].
 */
up_to: MessageId, 
/**
 * Why a query could not be understood, e.g. "Unknown date in after:", or what it names that does not
 * exist, e.g. a label. What could be understood was searched for all the same.
 */
query_error: string | null, };

export type ThreadRef = { thread_id: ThreadId, };

export type ThreadRow = { 
/**
 * In the views of what is waiting to be sent there is a row for every message, so two of them
 * can belong to one conversation. There `outbox_id` tells rows apart.
 */
id: ThreadId, account_id: AccountId, 
/**
 * Of encrypted mail it is the one inside as soon as this device has opened the message, which it also does
 * for rows on the screen. Until then it is the one outside, which often says no more than `...`. It is there
 * for whoever looks at the list, and nothing that leaves this device may contain it.
 */
subject: string, snippet: string, 
/**
 * Distinct participants, oldest first. In Sent and Drafts these are the recipients. Of a message that
 * names several authors this has the first one; the conversation shows them all. Whoever has only
 * begun to write an answer here is not among them.
 */
people: Array<RowPerson>, 
/**
 * Without what is still being written here, see `draft_id`: 0 if there is nothing else.
 */
message_count: number, unread_count: number, starred: boolean, important: boolean, muted: boolean, 
/**
 * Newest message in this view.
 */
date: number, 
/**
 * When its snooze ended, until the user opens it. The inbox is sorted by this instead of
 * `date`, and the row says why it is back.
 */
returned_at: number | null, 
/**
 * User-visible mailboxes other than the one being viewed. Archive, Sent, Drafts and the like are
 * not among them: a row has no room for what is said by other means, or goes without saying.
 */
label_ids: Array<MailboxId>, category: Category, 
/**
 * At most three, for the chips in the comfortable layout.
 */
attachments: Array<RowAttachment>, attachment_count: number, 
/**
 * The conversation contains an unsent draft.
 */
draft_id: DraftId | null, outbox_id: OutboxId | null, snoozed_until: number | null, scheduled_at: number | null, encrypted: boolean, invite: boolean, };

export type TlsMode = "implicit" | "start_tls" | "none";

export type TrustCertificateReq = { host: string, port: number, sha256: string, 
/**
 * `false` takes the exception back.
 */
trusted: boolean, };

export type TrustSenderReq = { 
/**
 * Address, or `@domain` for everyone there.
 */
sender: string, allow_images: boolean, };

export type UndoEventReq = { undo: number, };

export type UndoReq = { action_id: ActionId, };

export type UnlockReq = { passphrase: Secret, };

export type Unsubscribe = { 
/**
 * RFC 8058: a single request does it, without opening a page. Only offered if the message
 * carries a valid DKIM signature.
 */
one_click: boolean, url: string | null, 
/**
 * Address and subject of the mail that would be sent, which the UI shows first.
 */
mailto: string | null, };

export type UnsubscribeRes = { 
/**
 * Done by a one-click request or by a message that is on its way.
 */
done: boolean, 
/**
 * The user has to finish on this page.
 */
open_url: string | null, };

export type UpdateAccountReq = { account_id: AccountId, name: string | null, color: string | null, enabled: boolean | null, position: number | null, 
/**
 * If host, port, TLS mode or user name of a server change, its password has to come along:
 * a stored one is never sent to a server it was not entered for.
 *
 * An account that signs in through the browser needs a new `oauth_flow` only if the provider
 * changes, or the protocol at Microsoft.
 */
config: AccountConfig | null, password: Secret | null, 
/**
 * `None` changes nothing.
 */
smtp_password: SmtpPassword | null, oauth_flow: string | null, };

/**
 * `None` changes nothing.
 */
export type UpdateCalendarReq = { calendar_id: CalendarId, 
/**
 * Only on this device, like the colour.
 */
name: string | null, color: string | null, visible: boolean | null, 
/**
 * `true` makes it the one for new events.
 */
is_default: boolean | null, };

export type UpdateCalendarSourceReq = { source_id: CalendarSourceId, name: string | null, 
/**
 * For a server that was added by itself. It is tried first.
 */
password: Secret | null, };

/**
 * `None` changes nothing.
 */
export type UpdateMailboxReq = { mailbox_id: MailboxId, name: string | null, 
/**
 * Empty: no colour.
 */
color: string | null, hidden: boolean | null, synced: boolean | null, 
/**
 * Use it as the account's Archive, Drafts, Sent, Trash or Junk, instead of the one used so
 * far, which is an ordinary mailbox from then on. Kept on this device and stronger than what
 * the server or its names say.
 */
role: MailboxRole | null, 
/**
 * Put it under another mailbox; 0 for the top level.
 */
parent_id: MailboxId | null, };

/**
 * Automatic reply while away.
 */
export type Vacation = { enabled: boolean, 
/**
 * The first moment, the last moment, and `None` for no limit. A server that only knows days gets
 * those of this computer's time zone, with both ends included.
 */
from: number | null, until: number | null, subject: string, 
/**
 * Plain text.
 */
message: string, 
/**
 * Answer only people in the user's contacts, where the server can do that.
 */
contacts_only: boolean, };

/**
 * What a list shows. Views without an account cover all of them.
 */
export type View = { "type": "role", role: MailboxRole, account_id: AccountId | null, category: Category | null, } | { "type": "mailbox", mailbox_id: MailboxId, } | { "type": "starred", account_id: AccountId | null, } | { "type": "snoozed", account_id: AccountId | null, } | { "type": "scheduled", account_id: AccountId | null, } | { "type": "outbox", account_id: AccountId | null, } | { "type": "all", account_id: AccountId | null, } | { "type": "search", query: string, account_id: AccountId | null, };

/**
 * Why work that takes long stands still. It goes on by itself.
 */
export type Waits = { why: ApiError, 
/**
 * When that will be, if the server has said so.
 */
until: number | null, };

/**
 * Reasons to be careful with a message.
 */
export type Warning = { "type": "forged_sender" } | { "type": "misleading_name", claimed: string, } | { "type": "reply_to_differs", address: string, } | { "type": "lookalike_domain", resembles: string, } | { "type": "first_contact" } | { "type": "marked_phishing" };

export type WeekStart = "system" | "monday" | "saturday" | "sunday";

export type WhileLocked = "keep_working" | "disconnect";

export interface Methods {
  "app.bootstrap": { req: Empty; res: Bootstrap };
  "app.unlock": { req: UnlockReq; res: Bootstrap };
  /** Close the interface, not the engine: until `app.unlock` every method but that one, */
  /** `app.bootstrap` and `app.reset` answers `Locked` and notifications lose their content, while */
  /** syncing, snoozing and sending go on. */
  "app.lock": { req: Empty; res: Empty };
  /** `Auth` if `current` is wrong. `Unsupported` if it is to be removed and this system has no keychain */
  /** that could hold the key instead. */
  "app.set_passphrase": { req: SetPassphraseReq; res: Empty };
  /** Erase everything on this device and start empty. Nothing changes on any server. Works in */
  /** every state of the store: someone who forgot the passphrase has no other way out. */
  "app.reset": { req: Empty; res: Bootstrap };
  /** For the shell, before it exits: end undo periods, send what is due for at most `wait_secs`, */
  /** and return what is still unsent, scheduled mail included, so that it can ask. */
  "app.prepare_quit": { req: PrepareQuitReq; res: Array<OutboxItem> };
  /** Open a link from a message or the app in the browser, unless it looks deceptive. Only `http:` */
  /** and `https:`, confirmed or not; the UI hands `mailto:` to the composer. */
  "app.open_url": { req: OpenUrlReq; res: OpenUrlRes };
  "app.diagnostics": { req: Empty; res: Diagnostics };
  /** Takes all settings, so the caller sends one change after the other. */
  "settings.set": { req: Settings; res: Settings };
  /** Whether a mail server can be reached through this proxy, before it is saved: the one of the first */
  /** account, or without accounts a public one. Nothing is sent to it but the start of TLS. */
  "settings.try_proxy": { req: ProxySettings; res: Empty };
  /** Find out how to connect, from the address alone. `Invalid` if this is not an address, */
  /** `Unsupported` if the provider lets no mail program in. */
  "accounts.discover": { req: DiscoverReq; res: Discovery };
  /** Look for Proton Mail Bridge on this computer. Takes a few seconds at most, asks nobody else, and sends */
  /** nothing that is secret. That nothing was found is an answer and not an error. */
  "accounts.find_bridge": { req: FindBridgeReq; res: BridgeSearch };
  /** Sign in to check the configuration, then save the account and start syncing. What was typed is tidied up */
  /** first, so the account that comes back may have other settings than those that were asked for. */
  "accounts.add": { req: AddAccountReq; res: Account };
  /** Changes to the connection are tidied up and checked in the same way before they are saved. */
  "accounts.update": { req: UpdateAccountReq; res: Account };
  "accounts.reorder": { req: ReorderAccountsReq; res: Empty };
  /** Remove the account and all of its local data. Nothing changes on the server. */
  "accounts.remove": { req: AccountRef; res: Empty };
  /** Open the browser to sign in. `AppEvent::OAuth` tells when it is finished. The flow can then be */
  /** used, again after a failure, until an `accounts.add` or `accounts.update` with it succeeds. */
  /** One the engine does not know (any more) is `NotFound`. */
  "accounts.oauth_start": { req: OAuthStartReq; res: OAuthStartRes };
  /** For setting up an account by hand, and for the page where client ids are entered. */
  "accounts.oauth_providers": { req: Empty; res: Array<OAuthProviderInfo> };
  /** Give up every running `accounts.discover`, `accounts.add` and `accounts.update`. They answer */
  /** `Cancelled` and have changed nothing. Too late once the account is saved. */
  "accounts.cancel_setup": { req: Empty; res: Empty };
  /** Forget a flow, finished or not, and take back a permission that was given (not at Google: that */
  /** would end the sign-ins on the user's other computers as well). Never fails. */
  "accounts.oauth_cancel": { req: OAuthFlowRef; res: Empty };
  /** Accept exactly this certificate for this server from now on, or stop doing so. That holds for all ports of */
  /** the host, because one server usually answers at several. Only for a certificate the engine was shown since it */
  /** started and that has `can_trust`; otherwise `Permission`. */
  "accounts.trust_certificate": { req: TrustCertificateReq; res: Empty };
  /** Answers at once; `AppEvent::Sync` tells how it goes. */
  "accounts.sync_now": { req: SyncNowReq; res: Empty };
  "accounts.quota": { req: AccountRef; res: Quota | null };
  "accounts.vacation": { req: AccountRef; res: Vacation };
  "accounts.set_vacation": { req: SetVacationReq; res: Empty };
  /** An id that was deleted is restored under the same id, so that deleting can be undone. The same */
  /** holds for templates and rules. */
  "identities.save": { req: Identity; res: Identity };
  "identities.delete": { req: IdentityRef; res: Empty };
  "mailboxes.list": { req: Empty; res: Array<Mailbox> };
  "mailboxes.create": { req: CreateMailboxReq; res: Mailbox };
  "mailboxes.update": { req: UpdateMailboxReq; res: Mailbox };
  /** Remove a label or folder with everything under it. Messages that are in no other mailbox go */
  /** to Trash first, on every protocol; only then are the empty mailboxes deleted. The answer comes */
  /** when that is done, which can take minutes. */
  "mailboxes.delete": { req: MailboxRef; res: Empty };
  /** Trash and Junk only. Permanent. */
  "mailboxes.empty": { req: MailboxRef; res: Empty };
  /** Write one mbox file per mailbox into a folder. Can take long, because what is not on this device */
  /** is fetched; `AppEvent::ExportProgress` tells how far it is. One at a time, otherwise `Conflict`. */
  "mailboxes.export": { req: ExportMailboxReq; res: SavedPaths };
  /** The running export answers `Cancelled`. Files that are complete stay. */
  "mailboxes.cancel_export": { req: Empty; res: Empty };
  /** Put the mail in some files into a mailbox, on the server as well. It keeps its dates, and what the files */
  /** say about read and starred; without a word about that it counts as read, and it is never announced as */
  /** new. Answers when that is done, which takes a while: `AppEvent::ImportProgress` tells how far it is. One */
  /** at a time, otherwise `Conflict`. An error says how many messages have been imported before it. */
  "mailboxes.import": { req: ImportMailReq; res: ImportMailRes };
  /** The running import answers `Cancelled`. What has been imported stays. */
  "mailboxes.cancel_import": { req: Empty; res: Empty };
  "threads.list": { req: ListReq; res: ThreadPage };
  /** Also starts fetching every text of the conversation that is missing, in one go; */
  /** `messages.body` waits for that. */
  "threads.get": { req: ThreadRef; res: ThreadDetail };
  /** Fetches the text from the server if it is not on this device yet. */
  "messages.body": { req: BodyReq; res: MessageBody };
  "messages.source": { req: MessageRef; res: SourceRes };
  /** Save as .eml. */
  "messages.export": { req: ExportReq; res: SavedPaths };
  "messages.unsubscribe": { req: MessageRef; res: UnsubscribeRes };
  "messages.respond_invite": { req: RespondInviteReq; res: RespondInviteRes };
  "messages.send_receipt": { req: MessageRef; res: Empty };
  /** Download if necessary and open a read-only copy with the default application. A message is handed to the */
  /** interface instead. */
  "attachments.open": { req: OpenAttachmentReq; res: OpenAttachmentRes };
  "attachments.save": { req: SaveAttachmentsReq; res: SavedPaths };
  "senders.trust": { req: TrustSenderReq; res: Empty };
  "senders.block": { req: BlockSenderReq; res: Empty };
  /** Everyone who is blocked or may show images. */
  "senders.list": { req: Empty; res: Array<SenderEntry> };
  "actions.apply": { req: ActionReq; res: ActionRes };
  "actions.undo": { req: UndoReq; res: Empty };
  "search.suggest": { req: SuggestReq; res: Array<Suggestion> };
  /** [`Suggestion::Recent`] is not offered any more. Searching for it again remembers it again. */
  "search.forget": { req: ForgetSearchReq; res: Empty };
  /** An answer comes from the identity the message was sent to, a new message from the account that is */
  /** asked for, or else from `Settings::default_account`. */
  "compose.start": { req: ComposeReq; res: Draft };
  "drafts.get": { req: DraftRef; res: Draft };
  /** `Conflict` if `rev` is not the stored one: it was changed elsewhere, and nothing was written. */
  "drafts.save": { req: SaveDraftReq; res: SaveDraftRes };
  /** Undo brings it back, attachments included. */
  "drafts.discard": { req: DraftRef; res: ActionRes };
  "drafts.attach": { req: AttachReq; res: DraftAttachment };
  "drafts.detach": { req: DetachReq; res: Empty };
  /** `Conflict` as with `drafts.save`. `Crypto` if it cannot be protected as wanted, for one of the */
  /** recipients or because the sender has no key (the copy in Sent is encrypted, too), and if */
  /** something that was encrypted would go out readable. */
  "compose.send": { req: SendReq; res: SendRes };
  /** One answer for each address, in the same order, from the keys on this device at once. With */
  /** `lookup`, and if `key_lookup` is on, missing keys are looked up behind it, which ends in */
  /** `KeysChanged`. */
  "compose.check_recipients": { req: RecipientCheckReq; res: Array<RecipientCheck> };
  "outbox.list": { req: Empty; res: Array<OutboxItem> };
  /** Take a message back before it is sent, along with what `SendReq::archive` did. Returns the */
  /** draft. */
  "outbox.cancel": { req: OutboxRef; res: Draft };
  /** Send right away, or try again after a failure. If some recipients were rejected, only to them. */
  "outbox.send_now": { req: OutboxRef; res: Empty };
  /** The user has dealt with it. `Uncertain`: it did arrive, so file the copy in Sent. `Sent` with */
  /** `rejected` recipients: seen. Until then both stay in `outbox.list`, also across restarts. */
  "outbox.settle": { req: OutboxRef; res: Empty };
  "templates.save": { req: Template; res: Template };
  "templates.delete": { req: TemplateRef; res: Empty };
  /** For recipient fields: best matches first. */
  "contacts.suggest": { req: ContactQuery; res: Array<Contact> };
  "contacts.list": { req: ContactListReq; res: ContactPage };
  "contacts.save": { req: Contact; res: Contact };
  "contacts.delete": { req: ContactRef; res: Empty };
  /** A vCard file, or a table (CSV) as other mail programs, address books and spreadsheets write them. What */
  /** is in the file decides, not its name. */
  "contacts.import": { req: ImportReq; res: ImportRes };
  /** Everybody of that kind, into a vCard file, or into a table if the name of the file ends in `.csv`. */
  "contacts.export": { req: ExportContactsReq; res: Empty };
  "rules.list": { req: Empty; res: Array<Rule> };
  "rules.save": { req: Rule; res: Rule };
  "rules.delete": { req: RuleRef; res: Empty };
  "rules.reorder": { req: ReorderRulesReq; res: Empty };
  /** Apply to mail that is already here. Never forwards anything: that could not be undone. */
  "rules.run": { req: RuleRef; res: ActionRes };
  "keys.list": { req: Empty; res: Array<Key> };
  /** Fails if mail sent from this address elsewhere already carries another key: a second one */
  /** would make mail unreadable there, so that one has to be imported instead. */
  "keys.generate": { req: GenerateKeyReq; res: Key };
  /** `Auth` if a private key or a `.p12` file needs a password and got none or the wrong one. */
  "keys.import": { req: ImportKeyReq; res: ImportKeyRes };
  "keys.export": { req: ExportKeyReq; res: ExportKeyRes };
  "keys.set_trust": { req: SetTrustReq; res: Empty };
  /** Of one of the user's own OpenPGP keys. Others learn of it with the next mail. */
  "keys.set_expiry": { req: KeyExpiryReq; res: Key };
  /** Declare one of the user's own OpenPGP keys invalid, for good. It still opens old mail. The UI */
  /** offers to export the result afterwards, so that others can be told. */
  "keys.revoke": { req: RevokeKeyReq; res: Key };
  "keys.delete": { req: KeyRef; res: Empty };
  /** Ask the recipient's mail provider for their key (WKD), also if `Settings::key_lookup` is off. What */
  /** is found is stored as unverified, as if it had come by itself. */
  "keys.lookup": { req: LookupKeyReq; res: Array<Key> };
  "calendars.list": { req: Empty; res: Calendars };
  /** Find out where the calendars of a mail account are. No password is sent for that. */
  "calendars.look": { req: AccountRef; res: CalendarOffer };
  /** Open the browser to sign in for the calendars of an account; goes on like `accounts.oauth_start`. */
  "calendars.oauth_start": { req: AccountRef; res: OAuthStartRes };
  /** Show the calendars of a mail account. Answers when they are listed; their events follow. */
  "calendars.connect": { req: ConnectCalendarsReq; res: CalendarSource };
  /** Show the calendars of a CalDAV server. */
  "calendars.add_server": { req: AddCalendarServerReq; res: CalendarSource };
  "calendars.update_source": { req: UpdateCalendarSourceReq; res: CalendarSource };
  /** Take the calendars off this device. On the server nothing changes, and changes that have not */
  /** arrived there are lost. */
  "calendars.disconnect": { req: CalendarSourceRef; res: Empty };
  "calendars.update": { req: UpdateCalendarReq; res: Calendar };
  /** Answers at once; `AppEvent::CalendarsChanged` tells how it goes. */
  "calendars.sync_now": { req: Empty; res: Empty };
  "events.list": { req: EventListReq; res: EventPage };
  "events.get": { req: EventRef; res: EventDetail };
  /** Stored at once, and sent to the server by and by, as everything below. */
  "events.save": { req: SaveEventReq; res: EventSaved };
  "events.move": { req: MoveEventReq; res: EventSaved };
  "events.delete": { req: DeleteEventReq; res: EventSaved };
  "events.undo": { req: UndoEventReq; res: Empty };
  "events.settle": { req: SettleEventReq; res: Empty };
}
