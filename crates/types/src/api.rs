//! The typed RPC surface between the UI and the engine.
//!
//! [`rpc_api!`] is the only list of methods. From it come the trait the engine has to implement,
//! the dispatcher the desktop shell and the test bridge call, and the TypeScript method map. A
//! method that is missing or has the wrong type on either side does not compile.

use crate::{
    AccountConfig, AccountId, ActionId, Address, ApiError, CalendarId, CalendarSourceId, Category,
    CertificateProblem, ContactId, DraftId, ErrorKind, EventId, EventStatus, IdentityId, MailboxId,
    MailboxKind, MailboxRole, MessageId, OAuthProvider, OutboxId, ProviderCaps, Quota,
    RejectedRecipient, RuleId, Secret, TemplateId, ThreadId, Timestamp, TlsMode, Vacation,
};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

pub type ApiResult<T> = Result<T, ApiError>;

macro_rules! dto {
    ($($(#[$m:meta])* pub struct $name:ident { $($body:tt)* })*) => { $(
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
        #[cfg_attr(feature = "ts", derive(ts_rs::TS))]
        $(#[$m])*
        pub struct $name { $($body)* }
    )* };
    ($($(#[$m:meta])* pub enum $name:ident { $($body:tt)* })*) => { $(
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
        #[cfg_attr(feature = "ts", derive(ts_rs::TS))]
        #[serde(rename_all = "snake_case")]
        $(#[$m])*
        pub enum $name { $($body)* }
    )* };
}

// ───────────────────────────── Application ─────────────────────────────

dto! {
    /// Everything the UI needs to draw its first frame.
    pub struct Bootstrap {
        pub version: String,
        pub platform: Platform,
        /// Prefix for attachment and image URLs, without a trailing slash.
        pub resource_base: String,
        /// Unless it is `Open`, everything below is empty.
        pub store: StoreState,
        /// The user has set a passphrase, so locking is possible.
        pub passphrase_set: bool,
        pub accounts: Vec<Account>,
        pub mailboxes: Vec<Mailbox>,
        pub settings: Settings,
        pub sync: Vec<SyncStatus>,
        pub templates: Vec<Template>,
        pub tabs: Vec<TabCount>,
        /// Same as `outbox.list`: what is on its way, and what the user still has to deal with.
        pub outbox: Vec<OutboxItem>,
    }

    pub struct UnlockReq { pub passphrase: Secret }

    /// Set, change or (with `new: None`) remove the passphrase.
    pub struct SetPassphraseReq { pub current: Option<Secret>, pub new: Option<Secret> }

    pub struct PrepareQuitReq { pub wait_secs: u32 }

    pub struct OpenUrlReq {
        pub url: String,
        /// The text the user clicked, to detect links that lie about where they go.
        pub text: Option<String>,
        /// The message with the link in it. A sender who was confirmed by the user's own server may show
        /// their own address although the link leads to the service that has sent it for them.
        #[serde(default)]
        pub message_id: Option<MessageId>,
        /// The user has seen the warning and wants to go there.
        pub confirmed: bool,
    }

    pub struct OpenUrlRes {
        pub opened: bool,
        /// Set when the link was not opened because it looks deceptive.
        pub warning: Option<String>,
        /// The real destination in ASCII, so that look-alike letters show up as `xn--`.
        pub host: String,
    }

    pub struct Diagnostics {
        pub version: String,
        pub uptime_secs: u64,
        /// What this process occupies in memory, without the webview's own processes. On Linux a library that several
        /// programs use counts in part.
        pub memory_bytes: u64,
        pub database_bytes: u64,
        pub files_bytes: u64,
        pub messages: u64,
        pub threads: u64,
        pub queued_operations: u32,
        /// What was wrong with the data on this device, for a developer. It is checked some minutes after
        /// the start if the program had ended unexpectedly.
        pub problems: Vec<String>,
        pub accounts: Vec<AccountDiagnostics>,
    }

    /// For a report that the user may send to somebody: except for `last_error`, nothing in here tells
    /// who they are or which servers they use.
    pub struct AccountDiagnostics {
        pub account_id: AccountId,
        /// "imap", "pop3", "jmap", "graph" or "ews".
        pub protocol: String,
        pub connected: bool,
        /// The server announces changes at this moment, which is more than being able to.
        pub push: bool,
        /// Version and cipher, e.g. "TLSv1.3 TLS13_AES_256_GCM_SHA384". `None` while nothing is
        /// connected.
        pub tls: Option<String>,
        pub caps: ProviderCaps,
        pub last_sync: Option<Timestamp>,
        pub last_error: Option<ApiError>,
    }

    /// Also the payload of `settings.set`: the UI always sends the complete object.
    #[serde(default)]
    pub struct Settings {
        pub theme: Theme,
        pub density: Density,
        pub reading_pane: ReadingPane,
        /// Group messages into conversations. When off, the store gives every message a conversation
        /// of its own, so that nothing else has to know the difference.
        pub conversations: bool,
        /// Show inbox tabs.
        pub category_tabs: bool,
        /// Seconds during which sending can be undone: 0, 5, 10, 20 or 30.
        pub undo_send_secs: u32,
        pub load_remote_images: RemoteImages,
        /// About new mail and snoozes that are over. That a message could not be sent is always said,
        /// because the user believes that it is on its way.
        pub notifications: NotificationMode,
        /// Show sender and subject in notifications.
        pub notification_content: bool,
        pub notification_sound: bool,
        /// Minutes since midnight, local time. Equal values switch quiet hours off. In between nothing is
        /// announced but failed sending, that without a sound, and nothing is made up for afterwards.
        pub quiet_from: u32,
        pub quiet_until: u32,
        pub keyboard_shortcuts: bool,
        /// Where to go after archiving or deleting an open conversation.
        pub after_archive: AfterArchive,
        pub default_reply_all: bool,
        /// Seconds an open message stays unread; negative means never mark automatically.
        pub mark_read_after: i32,
        /// Days of mail whose text is kept on this device for offline use. 0 means everything.
        pub offline_days: u32,
        pub close_to_tray: bool,
        pub launch_at_login: bool,
        /// Minutes without input after which the app locks. 0 means never. Needs a passphrase.
        pub auto_lock_minutes: u32,
        pub while_locked: WhileLocked,
        /// Writes new messages. An answer comes from the address the message was sent to.
        pub default_account: Option<AccountId>,
        pub compose_plain_text: bool,
        pub send_read_receipts: ReceiptPolicy,
        /// Ask before sending something that mentions an attachment but has none.
        pub attachment_reminder: bool,
        pub proxy: Option<ProxySettings>,
        /// OAuth client ids entered by the user, for builds that ship without their own.
        pub oauth_clients: Vec<OAuthClient>,
        /// Allow looking up encryption keys of recipients at their mail provider (WKD).
        pub key_lookup: bool,
        pub onboarding_done: bool,
        /// The last ones used while writing, newest first. Here, because they are part of what the
        /// user wrote.
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Vec<String>"))]
        pub recent_emoji: Vec<String>,
        /// Of the interface, as a language tag such as `pt-BR`. Empty: that of the system.
        pub language: String,
        /// Which day a week begins with in the calendar.
        pub week_start: WeekStart,
        /// Announce events that are about to begin. Like everything else, not during quiet hours.
        pub event_reminders: bool,
        /// Minutes before a new event begins at which to announce it. `None`: not at all.
        pub default_reminder: Option<u32>,
    }

    /// With a proxy every connection goes through it: to mail servers, for pictures, keys, discovery
    /// and signing in. If it does not work, nothing does.
    pub struct ProxySettings {
        pub kind: ProxyKind,
        pub host: String,
        pub port: u16,
        /// `None`: it wants no login, and a stored password is deleted.
        pub username: Option<String>,
        /// Only on the way to the engine, which keeps it in the vault. In answers it is always
        /// `None`, and sending `None` leaves the stored one as it is. `Invalid` if there is none.
        pub password: Option<Secret>,
    }

    pub struct OAuthClient {
        pub provider: OAuthProvider,
        pub client_id: String,
        /// Google issues a "secret" for desktop apps that is not actually confidential.
        pub client_secret: Option<String>,
    }
}

dto! {
    #[derive(Copy, Eq)]
    pub enum Platform { Linux, Macos, Windows, Web }
    #[derive(Copy, Eq)]
    pub enum StoreState {
        Open,
        /// `app.unlock` with the passphrase.
        Locked,
        /// This system has no keychain for the key, so the user has to choose a passphrase, which
        /// `app.set_passphrase` takes with `current: None`.
        NeedsPassphrase,
        /// The data is there but its key cannot be read: the keychain is locked or was reset, or this
        /// is another computer. `app.bootstrap` tries again. If it is gone, only `app.reset` helps.
        KeyMissing,
        /// The database cannot be read. Only `app.reset` helps.
        Damaged,
    }
    #[derive(Copy, Eq, Default)]
    pub enum WhileLocked {
        /// Go on receiving and sending; notifications have no content. The keys stay in memory.
        #[default] KeepWorking,
        /// Disconnect, close the database and wipe the keys. Scheduled mail waits.
        Disconnect,
    }
    #[derive(Copy, Eq)]
    pub enum ProxyKind {
        /// `CONNECT`, as company networks use it.
        Http,
        /// Names are resolved by the proxy, so it works with Tor.
        Socks5,
    }
    #[derive(Copy, Eq, Default)]
    pub enum Theme { #[default] System, Light, Dark }
    #[derive(Copy, Eq, Default)]
    pub enum Density { Comfortable, #[default] Default, Compact }
    #[derive(Copy, Eq, Default)]
    pub enum ReadingPane { #[default] Off, Right, Bottom }
    #[derive(Copy, Eq, Default)]
    pub enum RemoteImages {
        /// Only from senders the user has allowed. Never if the message is a forgery, or if the server
        /// checks senders and could not confirm this one.
        #[default] Ask,
        /// Also from people the user has saved or written to, under the same condition.
        Contacts,
        Always,
    }
    #[derive(Copy, Eq, Default)]
    pub enum NotificationMode { All, #[default] Primary, Off }
    #[derive(Copy, Eq, Default)]
    pub enum AfterArchive { #[default] List, Newer, Older }
    #[derive(Copy, Eq, Default)]
    pub enum WeekStart {
        /// As is usual where the user is.
        #[default] System,
        Monday, Saturday, Sunday,
    }
    #[derive(Copy, Eq, Default)]
    pub enum ReceiptPolicy { #[default] Ask, Never, Always }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: Theme::default(),
            density: Density::default(),
            reading_pane: ReadingPane::default(),
            conversations: true,
            category_tabs: true,
            undo_send_secs: 10,
            load_remote_images: RemoteImages::default(),
            notifications: NotificationMode::default(),
            notification_content: true,
            notification_sound: false,
            quiet_from: 0,
            quiet_until: 0,
            keyboard_shortcuts: true,
            after_archive: AfterArchive::default(),
            default_reply_all: false,
            mark_read_after: 0,
            offline_days: 90,
            close_to_tray: true,
            launch_at_login: false,
            auto_lock_minutes: 0,
            while_locked: WhileLocked::default(),
            default_account: None,
            compose_plain_text: false,
            send_read_receipts: ReceiptPolicy::default(),
            attachment_reminder: true,
            proxy: None,
            oauth_clients: Vec::new(),
            key_lookup: true,
            onboarding_done: false,
            recent_emoji: Vec::new(),
            language: String::new(),
            week_start: WeekStart::default(),
            event_reminders: true,
            default_reminder: Some(10),
        }
    }
}

// ───────────────────────────── Accounts ─────────────────────────────

dto! {
    pub struct Account {
        pub id: AccountId,
        pub email: String,
        /// What the user calls it, e.g. "Work". Defaults to the address.
        pub name: String,
        /// Hex colour used wherever accounts are mixed.
        pub color: String,
        pub config: AccountConfig,
        /// Outgoing mail has a password of its own.
        pub own_smtp_password: bool,
        pub caps: ProviderCaps,
        /// If not, its mail stays on this device but is neither updated nor shown in the views that cover
        /// all accounts, and what it still has to send waits.
        pub enabled: bool,
        pub position: u32,
        pub identities: Vec<Identity>,
        /// Messages, drafts and unsent mail that exist nowhere else. The UI names the number before
        /// the account is removed.
        pub only_here: u32,
        /// Certificates the user accepted for its servers although nobody vouches for them.
        pub certificate_exceptions: Vec<CertificateProblem>,
    }

    pub struct Identity {
        /// 0 when creating.
        pub id: IdentityId,
        pub account_id: AccountId,
        pub name: String,
        pub email: String,
        pub reply_to: Option<String>,
        pub signature_html: String,
        pub is_default: bool,
        /// Fingerprint of the OpenPGP key used for signing.
        pub pgp_key: Option<String>,
        /// Fingerprint of the S/MIME certificate used for signing.
        pub smime_cert: Option<String>,
        pub sign_by_default: bool,
        pub encrypt_when_possible: bool,
    }

    pub struct DiscoverReq { pub email: String }

    pub struct Discovery {
        /// "Google", "Fastmail", … or the domain if the provider is unknown.
        pub provider: String,
        /// Best first. Empty if nothing was found, in which case the UI offers manual setup.
        pub candidates: Vec<Candidate>,
    }

    pub struct Candidate {
        pub config: AccountConfig,
        /// e.g. "IMAP · imap.example.com"
        pub label: String,
        pub source: DiscoverySource,
        /// OAuth is possible but no client id is configured for this provider.
        pub needs_client_id: bool,
        /// What to know before signing in, e.g. that IMAP has to be switched on first.
        pub hint: Option<String>,
        /// Page where the user can create the app password or token, or enable access.
        pub help_url: Option<String>,
        /// Hosts outside the domain of the address that nothing authenticated vouches for. The UI
        /// names them and asks before a password goes there. Usually empty.
        pub unverified_hosts: Vec<String>,
    }

    /// Ports that the user has typed. Without one, the usual ones are tried.
    pub struct FindBridgeReq { pub imap_port: Option<u16>, pub smtp_port: Option<u16> }

    /// What answers on this computer where Proton Mail Bridge usually does.
    pub struct BridgeSearch {
        /// Where Bridge hands out mail. `None` if it was not found.
        pub imap: Option<BridgePort>,
        /// Where the same Bridge takes mail for sending.
        pub smtp: Option<BridgePort>,
        /// Its certificate, unless something vouches for it or it was accepted before. Bridge makes one itself.
        pub certificate: Option<CertificateProblem>,
        /// Another program is where Bridge was expected. Only if Bridge was not found.
        pub other: Option<LocalProgram>,
    }

    pub struct BridgePort { pub port: u16, pub tls: TlsMode }

    pub struct LocalProgram {
        pub port: u16,
        /// Only for programs we know.
        pub name: Option<String>,
    }

    /// A provider that signs its users in through the browser.
    pub struct OAuthProviderInfo {
        pub provider: OAuthProvider,
        pub name: String,
        /// There is a client id for it, from this build or from the user. Without one the UI offers other
        /// ways to sign in first, and then asks for one.
        pub available: bool,
        /// What someone who registers a client id of their own has to enter as the address to return to.
        /// `None`: nothing.
        pub redirect_uri: Option<String>,
        /// Where to register one.
        pub guide_url: Option<String>,
    }

    pub struct AddAccountReq {
        pub email: String,
        /// What the user calls the account. Empty: its address.
        pub name: String,
        /// The name others see, for the first identity.
        pub display_name: String,
        /// `None`: one that no other account has.
        pub color: Option<String>,
        pub config: AccountConfig,
        /// Whatever `config.sign_in` asks for. Unused with OAuth.
        pub password: Option<Secret>,
        /// Separate SMTP password, for the rare server that needs one.
        pub smtp_password: Option<Secret>,
        /// From a finished `accounts.oauth_start`.
        pub oauth_flow: Option<String>,
    }

    pub struct UpdateAccountReq {
        pub account_id: AccountId,
        pub name: Option<String>,
        pub color: Option<String>,
        pub enabled: Option<bool>,
        pub position: Option<u32>,
        /// If host, port, TLS mode or user name of a server change, its password has to come along:
        /// a stored one is never sent to a server it was not entered for.
        ///
        /// An account that signs in through the browser needs a new `oauth_flow` only if the provider
        /// changes, or the protocol at Microsoft.
        pub config: Option<AccountConfig>,
        pub password: Option<Secret>,
        /// `None` changes nothing.
        pub smtp_password: Option<SmtpPassword>,
        pub oauth_flow: Option<String>,
    }

    /// All accounts, in the order they are shown.
    pub struct ReorderAccountsReq { pub account_ids: Vec<AccountId> }

    pub struct AccountRef { pub account_id: AccountId }

    pub struct OAuthStartReq {
        pub email: String,
        /// Decides provider, endpoints and scopes: Microsoft, for one, issues a token either for
        /// Graph or for IMAP and SMTP.
        pub config: AccountConfig,
    }

    pub struct OAuthStartRes {
        pub flow: String,
        /// Already opened in the browser; shown so the user can copy it.
        pub auth_url: String,
    }

    pub struct OAuthFlowRef { pub flow: String }

    pub struct TrustCertificateReq {
        pub host: String,
        pub port: u16,
        pub sha256: String,
        /// `false` takes the exception back.
        pub trusted: bool,
    }

    pub struct SyncNowReq { pub account_id: Option<AccountId> }

    pub struct SyncStatus {
        pub account_id: AccountId,
        pub state: SyncPhase,
        /// While downloading older mail: that of all mailboxes of the account together. More of it may turn out to be
        /// there, but `done` never starts over.
        pub done: Option<u64>,
        pub total: Option<u64>,
        pub error: Option<ApiError>,
        pub last_sync: Option<Timestamp>,
    }

    pub struct SetVacationReq { pub account_id: AccountId, pub vacation: Vacation }
}

/// Which password outgoing mail uses.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SmtpPassword {
    SameAsIncoming,
    Own { password: Secret },
}

dto! {
    #[derive(Copy, Eq)]
    pub enum DiscoverySource { BuiltIn, Provider, IspDatabase, Dns, JmapWellKnown, Autodiscover, Guess }
    #[derive(Copy, Eq)]
    pub enum SyncPhase {
        Offline,
        Connecting,
        /// Fetching changes.
        Syncing,
        /// Up to date with new mail; still downloading older messages. That it looks for news in between is not told.
        Backfilling,
        Idle,
        /// See `error`. Retries by itself if the error is transient.
        Error,
    }
}

// ───────────────────────────── Mailboxes ─────────────────────────────

dto! {
    pub struct Mailbox {
        pub id: MailboxId,
        pub account_id: AccountId,
        pub parent_id: Option<MailboxId>,
        pub name: String,
        pub role: Option<MailboxRole>,
        pub kind: MailboxKind,
        pub color: Option<String>,
        /// In the order of the server, or by name where it has none.
        pub position: u32,
        pub hidden: bool,
        /// Whether its messages are kept on this device. If not, opening it asks the server, searching
        /// finds its mail only there, and it has no counts.
        pub synced: bool,
        pub selectable: bool,
        pub can_rename: bool,
        pub can_delete: bool,
        /// Conversations, not messages: what the list will show.
        pub total: u32,
        pub unread: u32,
    }

    pub struct MailboxCount { pub mailbox_id: MailboxId, pub total: u32, pub unread: u32 }

    /// Counts of one inbox tab. Kept up to date with every change, like those of a mailbox.
    pub struct TabCount {
        pub account_id: AccountId,
        pub category: Category,
        pub total: u32,
        pub unread: u32,
        /// Up to three senders of unread mail, newest first.
        pub senders: Vec<String>,
    }

    pub struct CreateMailboxReq {
        pub account_id: AccountId,
        pub name: String,
        pub parent_id: Option<MailboxId>,
        pub kind: MailboxKind,
        pub color: Option<String>,
    }

    /// `None` changes nothing.
    pub struct UpdateMailboxReq {
        pub mailbox_id: MailboxId,
        pub name: Option<String>,
        /// Empty: no colour.
        pub color: Option<String>,
        pub hidden: Option<bool>,
        pub synced: Option<bool>,
        /// Use it as the account's Archive, Drafts, Sent, Trash or Junk, instead of the one used so
        /// far, which is an ordinary mailbox from then on. Kept on this device and stronger than what
        /// the server or its names say.
        pub role: Option<MailboxRole>,
        /// Put it under another mailbox; 0 for the top level.
        pub parent_id: Option<MailboxId>,
    }

    pub struct MailboxRef { pub mailbox_id: MailboxId }

    pub struct ExportMailboxReq {
        pub account_id: AccountId,
        /// `None` exports the whole account.
        pub mailbox_id: Option<MailboxId>,
        /// Folder chosen by the user.
        pub path: String,
    }

    pub struct ImportMailReq {
        /// A folder or label the messages are put into. A drop box takes them as well.
        pub mailbox_id: MailboxId,
        /// Chosen by the user: mbox files, as nearly every mail program writes them, and `.eml` files with one
        /// message each. What is in a file decides, not its name.
        pub paths: Vec<String>,
    }

    /// Messages are counted, not conversations.
    #[derive(Default)]
    pub struct ImportMailRes {
        pub imported: u32,
        /// Were in the mailbox already. So the same files can be imported again, for example after it was
        /// interrupted.
        pub present: u32,
        /// Neither. `reason` is a sentence about the first of them.
        pub refused: u32,
        pub reason: Option<String>,
    }
}

// ───────────────────────────── Conversations ─────────────────────────────

/// What a list shows. Views without an account cover all of them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum View {
    Role {
        role: MailboxRole,
        account_id: Option<AccountId>,
        category: Option<Category>,
    },
    Mailbox {
        mailbox_id: MailboxId,
    },
    Starred {
        account_id: Option<AccountId>,
    },
    Snoozed {
        account_id: Option<AccountId>,
    },
    Scheduled {
        account_id: Option<AccountId>,
    },
    Outbox {
        account_id: Option<AccountId>,
    },
    /// Everything except trash and junk.
    All {
        account_id: Option<AccountId>,
    },
    Search {
        query: String,
        account_id: Option<AccountId>,
    },
}

dto! {
    pub struct ListReq {
        pub view: View,
        pub offset: u32,
        pub limit: u32,
        /// For showing what a filter finds while it is being written: only from this device, and the
        /// query is not remembered.
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional, as = "Option<bool>"))]
        pub preview: bool,
    }

    pub struct ThreadPage {
        /// Conversations in the whole view, as far as this device knows them; see `coverage`.
        pub total: u32,
        pub unread: u32,
        pub items: Vec<ThreadRow>,
        /// Lets the UI choose between "Nothing here", "Loading" and "Only searched on this device".
        pub coverage: Coverage,
        /// The newest message in the store when this page was read. For [`Target::Everything`].
        pub up_to: MessageId,
        /// Why a query could not be understood, e.g. "Unknown date in after:", or what it names that does not
        /// exist, e.g. a label. What could be understood was searched for all the same.
        pub query_error: Option<String>,
    }

    pub struct ThreadRow {
        /// In the views of what is waiting to be sent there is a row for every message, so two of them
        /// can belong to one conversation. There `outbox_id` tells rows apart.
        pub id: ThreadId,
        pub account_id: AccountId,
        /// Of encrypted mail it is the one inside as soon as this device has opened the message, which it also does
        /// for rows on the screen. Until then it is the one outside, which often says no more than `...`. It is there
        /// for whoever looks at the list, and nothing that leaves this device may contain it.
        pub subject: String,
        pub snippet: String,
        /// Distinct participants, oldest first. In Sent and Drafts these are the recipients. Of a message that
        /// names several authors this has the first one; the conversation shows them all. Whoever has only
        /// begun to write an answer here is not among them.
        pub people: Vec<RowPerson>,
        /// Without what is still being written here, see `draft_id`: 0 if there is nothing else.
        pub message_count: u32,
        pub unread_count: u32,
        pub starred: bool,
        pub important: bool,
        pub muted: bool,
        /// Newest message in this view.
        pub date: Timestamp,
        /// When its snooze ended, until the user opens it. The inbox is sorted by this instead of
        /// `date`, and the row says why it is back.
        pub returned_at: Option<Timestamp>,
        /// User-visible mailboxes other than the one being viewed. Archive, Sent, Drafts and the like are
        /// not among them: a row has no room for what is said by other means, or goes without saying.
        pub label_ids: Vec<MailboxId>,
        pub category: Category,
        /// At most three, for the chips in the comfortable layout.
        pub attachments: Vec<RowAttachment>,
        pub attachment_count: u32,
        /// The conversation contains an unsent draft.
        pub draft_id: Option<DraftId>,
        pub outbox_id: Option<OutboxId>,
        pub snoozed_until: Option<Timestamp>,
        pub scheduled_at: Option<Timestamp>,
        pub encrypted: bool,
        pub invite: bool,
    }

    pub struct RowPerson {
        /// Short name; "me" for the user.
        pub name: String,
        pub email: String,
        pub unread: bool,
    }

    pub struct RowAttachment {
        pub message_id: MessageId,
        pub part: String,
        pub name: String,
        pub mime: String,
        pub dangerous: bool,
    }

    pub struct ThreadRef { pub thread_id: ThreadId }

    pub struct ThreadDetail {
        pub id: ThreadId,
        pub account_id: AccountId,
        /// As in [`ThreadRow::subject`], and so is that of every message.
        pub subject: String,
        pub label_ids: Vec<MailboxId>,
        pub mailbox_ids: Vec<MailboxId>,
        pub starred: bool,
        pub important: bool,
        pub muted: bool,
        pub snoozed_until: Option<Timestamp>,
        pub category: Category,
        /// Oldest first. Copies of the same message in several folders appear once. Includes what is
        /// still in the outbox; see `Message::outbox`.
        pub messages: Vec<Message>,
        pub drafts: Vec<Draft>,
    }

    pub struct Message {
        pub id: MessageId,
        pub thread_id: ThreadId,
        pub account_id: AccountId,
        pub from: Address,
        /// The other authors, if `From` names several. That is rare, and a way to stand next to somebody
        /// the user knows, so the UI shows all of them. `ThreadRow::people` has them, too.
        pub also_from: Vec<Address>,
        /// Set if someone else sent it on behalf of `from`.
        pub sender: Option<Address>,
        pub reply_to: Vec<Address>,
        pub to: Vec<Address>,
        pub cc: Vec<Address>,
        pub bcc: Vec<Address>,
        pub date: Timestamp,
        pub subject: String,
        pub snippet: String,
        pub unread: bool,
        pub starred: bool,
        pub answered: bool,
        pub forwarded: bool,
        /// Sent by one of the user's own identities.
        pub outgoing: bool,
        pub size: u64,
        pub mailbox_ids: Vec<MailboxId>,
        pub attachments: Vec<Attachment>,
        pub auth: AuthVerdict,
        pub warnings: Vec<Warning>,
        pub security: Security,
        pub unsubscribe: Option<Unsubscribe>,
        pub invite: Option<Invite>,
        /// Who would get a read receipt, while that is for the user to decide: the sender has asked for
        /// one, none was sent, and the settings say `Ask`. Or they say `Always` and the engine does not
        /// send it by itself, because it would go to somebody else than the sender, the sender may be
        /// forged, or the message is junk.
        pub receipt_to: Option<String>,
        /// The text is on this device already.
        pub body_ready: bool,
        /// Set from the moment `compose.send` returns until the message is known to be in Sent:
        /// within the undo period, scheduled, waiting, failed or uncertain. Until then it is read
        /// like any other message. The copy found in Sent takes over this row.
        pub outbox: Option<OutboxItem>,
    }

    pub struct Attachment {
        pub message_id: MessageId,
        pub part: String,
        pub name: String,
        pub mime: String,
        pub size: u64,
        /// Already downloaded.
        pub local: bool,
        /// Programs, scripts, disk images, macro documents. Chooses the icon; whether to warn is
        /// decided by `attachments.open`.
        pub dangerous: bool,
        /// Shown inside the message, too.
        pub inline: bool,
        /// Where the UI can load it from, if it is a picture a webview can show.
        pub preview_url: Option<String>,
    }

    /// What the account's own server concluded about the sender. All `None` means "not checked", which
    /// is not the same as "passed".
    #[derive(Default)]
    #[serde(default)]
    pub struct AuthVerdict {
        pub spf: Option<bool>,
        pub dkim: Option<bool>,
        pub dmarc: Option<bool>,
        /// Domains that signed or sent the message.
        pub signed_by: Option<String>,
        pub mailed_by: Option<String>,
    }

    #[derive(Default)]
    #[serde(default)]
    pub struct Security {
        pub scheme: Option<CryptoScheme>,
        pub encrypted: bool,
        /// `false` when encrypted but we lack the key or decryption failed.
        pub decrypted: bool,
        pub signature: SignatureState,
        /// Who signed, as stated by the key or certificate.
        pub signer: Option<String>,
        pub fingerprint: Option<String>,
        /// What went wrong, for the user.
        pub problem: Option<String>,
        /// When it was signed, as the signature says. The UI shows it if it is far from the date of the
        /// message: somebody may have sent an old one again.
        pub signed_at: Option<Timestamp>,
    }

    pub struct Unsubscribe {
        /// RFC 8058: a single request does it, without opening a page. Only offered if the message
        /// carries a valid DKIM signature.
        pub one_click: bool,
        pub url: Option<String>,
        /// Address and subject of the mail that would be sent, which the UI shows first.
        pub mailto: Option<String>,
    }

    pub struct Invite {
        pub method: String,
        pub uid: String,
        /// The calendar part, for `attachments.open`: hands the event to the user's calendar.
        pub part: Option<String>,
        pub title: String,
        pub start: Timestamp,
        pub end: Option<Timestamp>,
        /// `start` is then midnight UTC of the first day and `end` midnight UTC of the last day,
        /// inclusive. Format both in UTC, or the day is wrong west of Greenwich.
        pub all_day: bool,
        pub location: Option<String>,
        pub description: Option<String>,
        pub organizer: Option<Address>,
        pub attendees: Vec<InviteAttendee>,
        /// e.g. "Weekly on Monday". When such an event ends is not worked out, so it is never over.
        pub recurrence: Option<String>,
        /// The user's own answer so far.
        pub my_response: Option<InviteResponse>,
        /// The event is in one of the user's calendars.
        #[serde(default)]
        pub in_calendar: Option<EventRef>,
    }

    pub struct InviteAttendee { pub address: Address, pub response: Option<InviteResponse> }

    pub struct BodyReq {
        pub message_id: MessageId,
        /// Load remote images this once, whatever the settings say.
        pub load_images: bool,
    }

    pub struct MessageBody {
        pub message_id: MessageId,
        /// The subject inside the encryption, if the message has one there. Shown instead of the outer
        /// one, which then says nothing.
        pub subject: Option<String>,
        /// Sanitised HTML fragment for a sandboxed frame. Plain text arrives converted, with links
        /// and quotes marked up. Quoted history is wrapped in `<details class="pr-quote">`.
        ///
        /// No real web address appears in it. A webview may look up or connect to the host of a link
        /// on its own, which tells the sender that the message was read. Links are numbered instead:
        /// `href="pr-link:<message_id>/<index into links>"`, with the real address as `title`.
        pub html: String,
        pub links: Vec<BodyLink>,
        /// The message has no styling of its own and can follow the app's theme.
        pub plain: bool,
        pub blocked_images: u32,
        pub blocked_trackers: u32,
        pub images_loaded: bool,
        /// Very long text was cut; `messages.source` has everything.
        pub truncated: bool,
        /// Final, now that the message has been decrypted and its signature checked.
        pub security: Security,
        pub attachments: Vec<Attachment>,
        pub invite: Option<Invite>,
    }

    pub struct BodyLink {
        /// `http:`, `https:` or `mailto:`; nothing else survives sanitising.
        pub url: String,
        /// What the user sees, to detect links that lie about where they go.
        pub text: String,
    }

    pub struct MessageRef { pub message_id: MessageId }

    pub struct SourceRes { pub source: String, pub truncated: bool }

    pub struct OpenAttachmentReq {
        pub message_id: MessageId,
        pub part: String,
        /// The user has seen the warning and wants to open it.
        pub confirmed: bool,
    }

    pub struct OpenAttachmentRes {
        /// Another program has it.
        pub opened: bool,
        /// Set when it was not opened because it can run programs.
        pub warning: Option<String>,
        /// Set if it is a message. The interface shows it, so nothing else was opened.
        pub message: Option<AttachedMessage>,
    }

    /// A message that is attached to another one: forwarded as a file, returned by a server, or part of a digest.
    pub struct AttachedMessage {
        /// It is in no mailbox. This id is made up, and good for `messages.body`, `attachments.open` and
        /// `attachments.save` until the program ends.
        pub id: MessageId,
        /// As the message says it. Whoever has attached it could have written anything.
        pub from: Vec<Address>,
        pub to: Vec<Address>,
        pub cc: Vec<Address>,
        pub subject: String,
        pub date: Option<Timestamp>,
    }

    pub struct SaveAttachmentsReq {
        pub message_id: MessageId,
        /// Empty means all.
        pub parts: Vec<String>,
        /// Folder or, for a single part, file. `None` uses the Downloads folder.
        pub path: Option<String>,
    }

    pub struct SavedPaths { pub paths: Vec<String> }

    pub struct ExportReq { pub message_id: MessageId, pub path: Option<String> }

    pub struct TrustSenderReq {
        /// Address, or `@domain` for everyone there.
        pub sender: String,
        pub allow_images: bool,
    }

    /// New mail from a blocked sender goes to Junk without a notification. `@domain` means exactly that
    /// domain, not those below it. The same decision as in [`Contact`], which `ContactsChanged` reports.
    pub struct BlockSenderReq { pub sender: String, pub blocked: bool }

    /// Someone the user made a decision about. `@domain` stands for everyone there.
    pub struct SenderEntry { pub sender: String, pub blocked: bool, pub allow_images: bool }

    pub struct UnsubscribeRes {
        /// Done by a one-click request or by a message that is on its way.
        pub done: bool,
        /// The user has to finish on this page.
        pub open_url: Option<String>,
    }

    pub struct RespondInviteReq {
        pub message_id: MessageId,
        pub response: InviteResponse,
        pub comment: Option<String>,
        /// Put the event into this calendar as well. One that is in a calendar already gets the answer
        /// there, and is not added a second time.
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional))]
        pub calendar_id: Option<CalendarId>,
    }

    pub struct RespondInviteRes {
        /// Where the event is now, if it is in a calendar.
        pub in_calendar: Option<EventRef>,
    }

    pub struct ActionReq { pub target: Target, pub action: Action }

    pub struct ActionRes {
        /// For `actions.undo`. `None` if there is nothing to undo.
        pub undo: Option<ActionId>,
        /// Conversations changed.
        pub count: u32,
        /// It has worked only for some of them, and this is what stopped it. The rest is as it was.
        pub error: Option<ApiError>,
    }

    pub struct UndoReq { pub action_id: ActionId }
}

dto! {
    #[derive(Copy, Eq)]
    pub enum CryptoScheme { OpenPgp, Smime }
    #[derive(Copy, Eq, Default)]
    pub enum SignatureState {
        #[default] None,
        /// Valid, made by the address in From, covers everything that is shown, and the key is
        /// verified or its certificate chains to a trusted authority.
        Trusted,
        /// Like `Trusted`, but nothing vouches for the key.
        Valid,
        /// Valid, but by somebody else than From, or for a part of the message only. Not a good sign.
        Mismatch,
        /// The message was changed or the signature is broken.
        Invalid,
        UnknownKey,
    }
    #[derive(Copy, Eq)]
    pub enum InviteResponse { Accepted, Tentative, Declined }
    /// How much of a view is on this device.
    #[derive(Copy, Eq)]
    pub enum Coverage {
        Complete,
        /// Older mail is on its way, or the server is still searching.
        /// [`AppEvent::CoverageChanged`] says when that is over, even if nothing was found.
        Loading,
        /// The server has or may have more: offline, it could not be asked, or the mailbox is not
        /// kept here.
        Partial,
    }
}

/// Reasons to be careful with a message.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Warning {
    /// DMARC failed: the sender's domain disowns this message.
    ForgedSender,
    /// The display name contains a different address or the name of someone else in the contacts.
    MisleadingName {
        claimed: String,
    },
    /// Replies go to another domain.
    ReplyToDiffers {
        address: String,
    },
    /// Looks like a domain the user corresponds with, or that of a well-known company, but is not.
    LookalikeDomain {
        resembles: String,
    },
    /// Never wrote before. Informational.
    FirstContact,
    MarkedPhishing,
}

/// What an action applies to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Target {
    /// `view` tells which copies are meant: archiving from the inbox does not touch a copy in
    /// another folder.
    Threads {
        ids: Vec<ThreadId>,
        view: Option<View>,
    },
    Messages {
        ids: Vec<MessageId>,
    },
    /// The conversation that is open, as far as it was on the screen. What has arrived in it since is left alone, as
    /// with `Everything`: nobody has decided about it.
    Open {
        id: ThreadId,
        view: Option<View>,
        up_to: MessageId,
    },
    /// "Select all 3,204 conversations". Messages that arrived after the list was read are left
    /// alone: local ids only grow, so they have a higher one than `up_to` from [`ThreadPage`].
    Everything {
        view: View,
        up_to: MessageId,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Action {
    Archive,
    MoveToInbox,
    Trash,
    /// Not undoable. Only offered in Trash and Junk.
    DeleteForever,
    Junk,
    NotJunk,
    MarkRead,
    MarkUnread,
    Star,
    Unstar,
    Important,
    NotImportant,
    /// File into a folder; for label accounts, add the label and leave the inbox.
    Move {
        mailbox_id: MailboxId,
    },
    AddLabel {
        mailbox_id: MailboxId,
    },
    RemoveLabel {
        mailbox_id: MailboxId,
    },
    /// Archive now and keep future replies out of the inbox.
    Mute,
    Unmute,
    Snooze {
        until: Timestamp,
    },
    Unsnooze,
    /// Move to another tab. `always` teaches the sender's category.
    SetCategory {
        category: Category,
        always: bool,
    },
}

// ───────────────────────────── Search ─────────────────────────────

dto! {
    pub struct SuggestReq { pub text: String, pub limit: u32 }

    pub struct ForgetSearchReq {
        /// As it was offered. `None`: everything that was searched for until now.
        pub query: Option<String>,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Suggestion {
    Recent {
        query: String,
    },
    Contact {
        address: Address,
    },
    Thread {
        thread_id: ThreadId,
        subject: String,
        from: String,
        date: Timestamp,
    },
    Label {
        mailbox_id: MailboxId,
        name: String,
    },
    /// Completion of an operator, e.g. `has:attachment`.
    Operator {
        text: String,
        description: String,
    },
}

// ───────────────────────────── Compose ─────────────────────────────

/// What a new composer starts from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ComposeFrom {
    Blank {
        account_id: Option<AccountId>,
    },
    Reply {
        message_id: MessageId,
        all: bool,
    },
    Forward {
        message_id: MessageId,
        as_attachment: bool,
    },
    /// Start over from a message that was already sent.
    EditAsNew {
        message_id: MessageId,
    },
    /// Go on with a draft that another device left on the server. Replaces it when saved.
    Continue {
        message_id: MessageId,
    },
    Mailto {
        url: String,
    },
    Template {
        template_id: TemplateId,
    },
}

dto! {
    pub struct ComposeReq { pub from: ComposeFrom }

    pub struct Draft {
        /// Reserved by `compose.start`, so files can be attached at once. Nothing else exists of it
        /// until the first save.
        pub id: DraftId,
        /// Changes with every stored version, also with those from other devices. Hand back what you
        /// got; 0 until saved for the first time.
        pub rev: u32,
        /// Follows from the identity. When it changes, the draft keeps its id and its files, the copy
        /// on the old server goes, and the conversation can become another one, see
        /// `SaveDraftRes::thread_id`.
        pub account_id: AccountId,
        pub identity_id: IdentityId,
        /// Message being answered or forwarded.
        pub related: Option<MessageId>,
        pub thread_id: Option<ThreadId>,
        pub kind: DraftKind,
        pub to: Vec<Address>,
        pub cc: Vec<Address>,
        pub bcc: Vec<Address>,
        pub subject: String,
        /// What the user writes, without the quoted original.
        ///
        /// `compose.start` begins it with an empty line to write on, `<div><br></div>`. If there is a
        /// signature, a second one follows, which keeps it apart from the text, and then the signature
        /// as `<div class="pr-signature">`. The UI replaces that element when the sender changes, and
        /// sending adds nothing. A picture that is not loaded, because it is on some server, is
        /// `<img class="pr-blocked" data-src="https://…">` here and in `quote_html`; an editor has to
        /// leave that alone, and it is sent as an ordinary picture.
        pub html: String,
        /// The original message, sanitised. Appended when sending unless the user removed it.
        pub quote_html: Option<String>,
        /// The original was encrypted. While the draft holds the quote, or passages of it in `html`, it
        /// is neither uploaded nor sent in clear: `compose.send` with `encrypt: false` fails with
        /// `Crypto`, and the UI offers to remove the quote. The engine keeps this with the draft and
        /// does not believe the caller.
        pub quote_encrypted: bool,
        pub plain_text: bool,
        pub attachments: Vec<DraftAttachment>,
        pub sign: bool,
        pub encrypt: bool,
        pub scheme: CryptoScheme,
        /// The user has chosen these three. Otherwise the UI goes on adapting them to the identity and
        /// the recipients, also after the draft was opened again.
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "bool"))]
        pub crypto_chosen: bool,
        pub request_receipt: bool,
        pub high_priority: bool,
        /// `false` while it exists only on this device: not uploaded yet, or not allowed to be,
        /// because it is meant to be encrypted and there is no key of the user's own.
        pub on_server: bool,
        pub updated_at: Timestamp,
    }

    pub struct DraftAttachment {
        pub id: String,
        pub name: String,
        pub mime: String,
        pub size: u64,
        /// Set for pictures placed in the text; referenced as `cid:<value>` from `html`.
        pub content_id: Option<String>,
        /// Where the UI can load it from, if it is a picture a webview can show.
        pub preview_url: Option<String>,
        /// It came from an encrypted message. While the draft holds it, nothing of the draft is
        /// uploaded in clear, and sending it in clear takes `SendReq::reveal_files`.
        pub was_encrypted: bool,
    }

    pub struct SaveDraftReq {
        pub draft: Draft,
        /// Save although the stored draft is newer or gone. The other version is kept as a draft of
        /// its own.
        pub force: bool,
    }

    pub struct SaveDraftRes {
        pub draft_id: DraftId,
        pub rev: u32,
        pub thread_id: ThreadId,
        pub saved_at: Timestamp,
        /// As in [`Draft`]. A copy that is still being uploaded counts as not there.
        pub on_server: bool,
    }

    pub struct DraftRef { pub draft_id: DraftId }

    pub struct AttachReq {
        pub draft_id: DraftId,
        pub source: AttachSource,
        /// Place it in the text instead of listing it.
        pub inline: bool,
    }

    pub struct DetachReq { pub draft_id: DraftId, pub attachment_id: String }

    pub struct SendReq {
        pub draft: Draft,
        /// `None` sends now, after the undo period.
        pub send_at: Option<Timestamp>,
        /// Archive the conversation as well.
        pub archive: bool,
        /// The user was asked, and wants files that were encrypted (`DraftAttachment::was_encrypted`) to
        /// go out readable. Without it that fails with `Crypto`. There is no such way for text: it can
        /// hide things nobody sees when agreeing.
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional, as = "Option<bool>"))]
        pub reveal_files: bool,
    }

    pub struct SendRes {
        pub outbox_id: OutboxId,
        pub thread_id: ThreadId,
        /// Until then `outbox.cancel` brings the draft back.
        pub undo_until: Timestamp,
    }

    pub struct OutboxRef { pub outbox_id: OutboxId }

    pub struct OutboxItem {
        pub id: OutboxId,
        pub account_id: AccountId,
        pub thread_id: ThreadId,
        pub to: Vec<Address>,
        pub subject: String,
        pub state: OutboxState,
        pub send_at: Timestamp,
        pub attempts: u32,
        pub error: Option<ApiError>,
        pub rejected: Vec<RejectedRecipient>,
    }

    pub struct RecipientCheckReq {
        pub emails: Vec<String>,
        /// Encryption is wanted, or would be used if it were possible: look for missing keys. Their
        /// mail providers hear of it, so do it only for addresses that are complete.
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional, as = "Option<bool>"))]
        pub lookup: bool,
    }

    /// Whether encrypted mail can be sent to someone.
    pub struct RecipientCheck {
        /// As it was asked for.
        pub email: String,
        pub pgp: bool,
        pub smime: bool,
        /// The key was verified by the user or comes from an authority.
        pub verified: bool,
        /// Something the user should see, e.g. that the key expired, or that another key has turned up
        /// for the same address.
        pub note: Option<String>,
    }

    pub struct Template { pub id: TemplateId, pub name: String, pub subject: String, pub html: String }

    pub struct TemplateRef { pub template_id: TemplateId }
}

dto! {
    #[derive(Copy, Eq)]
    pub enum DraftKind { New, Reply, ReplyAll, Forward }
    #[derive(Copy, Eq)]
    pub enum OutboxState {
        /// Within the undo period, or waiting for its time.
        Scheduled,
        Sending,
        Sent,
        /// Will be retried.
        Waiting,
        /// Needs the user; see `error`.
        Failed,
        /// The connection broke at the worst moment: it may or may not have been sent.
        Uncertain,
        /// Taken back by the user. Only in events.
        Cancelled,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AttachSource {
    /// From a file dialog or a drop onto the window. Like every path in this API it is refused with
    /// `Permission` unless the shell has seen the user choose it.
    Path { path: String },
    /// Pasted data.
    Bytes {
        name: String,
        mime: String,
        base64: String,
    },
    /// A part of an existing message.
    Part { message_id: MessageId, part: String },
}

// ───────────────────────────── Contacts, rules ─────────────────────────────

dto! {
    pub struct ContactQuery { pub text: String, pub limit: u32 }

    pub struct ContactListReq {
        /// Matches the beginning of words in names and addresses. Empty: everybody.
        pub text: String,
        pub kind: ContactKind,
        pub offset: u32,
        pub limit: u32,
    }

    /// Ordered by name, those without one by address.
    pub struct ContactPage { pub items: Vec<Contact>, pub total: u32 }

    /// File chosen by the user.
    pub struct ExportContactsReq { pub kind: ContactKind, pub path: String }

    pub struct Contact {
        /// 0 when creating.
        pub id: ContactId,
        pub name: String,
        pub email: String,
        /// Messages exchanged; drives the order of suggestions.
        pub frequency: u32,
        pub last_contact: Option<Timestamp>,
        /// Added by the user rather than collected from mail.
        pub saved: bool,
        /// The same decisions as in `senders.*`, for exactly this address.
        pub allow_images: bool,
        pub blocked: bool,
        pub category: Option<Category>,
    }

    pub struct ContactRef { pub contact_id: ContactId }

    pub struct ImportReq { pub path: String }

    pub struct ImportRes { pub imported: u32, pub skipped: u32 }

    /// A filter: a search query plus what to do with new mail that matches it.
    pub struct Rule {
        /// 0 when creating.
        pub id: RuleId,
        pub name: String,
        pub enabled: bool,
        /// `None` applies to every account. An action that names a mailbox is then left out for mail of the
        /// accounts that do not have it.
        pub account_id: Option<AccountId>,
        /// Same syntax as the search box.
        pub query: String,
        pub actions: Vec<RuleAction>,
        /// Do not look at later rules after this one matched.
        pub stop: bool,
        pub position: u32,
        /// Also runs on the server, so it works while this device is off.
        pub on_server: bool,
        /// A remark about this filter for the user: usually why it does not run on the server.
        pub server_note: Option<String>,
    }

    pub struct RuleRef { pub rule_id: RuleId }

    pub struct ReorderRulesReq { pub rule_ids: Vec<RuleId> }
}

dto! {
    #[derive(Copy, Eq, Default)]
    pub enum ContactKind { #[default] All, Saved, Blocked }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RuleAction {
    Archive,
    MarkRead,
    Star,
    Important,
    AddLabel {
        mailbox_id: MailboxId,
    },
    Move {
        mailbox_id: MailboxId,
    },
    Trash,
    NeverJunk,
    SetCategory {
        category: Category,
    },
    Forward {
        to: String,
    },
    /// Do not notify.
    Quiet,
}

// ───────────────────────────── Keys ─────────────────────────────

dto! {
    /// An OpenPGP key or S/MIME certificate.
    pub struct Key {
        pub scheme: CryptoScheme,
        pub fingerprint: String,
        pub user_ids: Vec<String>,
        pub emails: Vec<String>,
        /// We hold the private part, so it can sign and decrypt.
        pub private: bool,
        pub created: Timestamp,
        pub expires: Option<Timestamp>,
        pub revoked: bool,
        pub algorithm: String,
        pub trust: KeyTrust,
        pub source: KeySource,
        /// S/MIME: issuing authority.
        pub issuer: Option<String>,
        /// S/MIME: whether that authority is one of those everybody trusts.
        pub issuer_trusted: Option<bool>,
        /// Mail to at least one of its addresses is encrypted with it, if the user wants encryption. Of
        /// several keys for one address only one is used.
        pub in_use: bool,
    }

    /// Always OpenPGP. S/MIME certificates come from an authority and are imported.
    pub struct GenerateKeyReq { pub identity_id: IdentityId, pub expires_days: Option<u32> }

    /// One of `text` and `path`.
    pub struct ImportKeyReq {
        /// Armored key or certificate the user pasted.
        pub text: Option<Secret>,
        /// Key, certificate or PKCS #12 file the user chose.
        pub path: Option<String>,
        pub password: Option<Secret>,
    }

    /// `skipped`: keys in the file that are damaged or of a kind we cannot use.
    pub struct ImportKeyRes { pub keys: Vec<Key>, pub skipped: u32 }

    pub struct KeyRef { pub fingerprint: String }

    /// `None`: it does not expire.
    pub struct KeyExpiryReq { pub fingerprint: String, pub expires: Option<Timestamp> }

    pub struct RevokeKeyReq { pub fingerprint: String, pub reason: RevokeReason }

    pub struct ExportKeyReq {
        pub fingerprint: String,
        pub private: bool,
        /// Protects an exported private key. Required when `private` is set.
        pub password: Option<Secret>,
        /// File to write. Required when `private` is set: a private key never passes through the UI.
        pub path: Option<String>,
    }

    /// Armored key or certificate, unless it went to a file.
    pub struct ExportKeyRes { pub data: Option<String> }

    pub struct SetTrustReq { pub fingerprint: String, pub trust: KeyTrust }

    pub struct LookupKeyReq { pub email: String }
}

dto! {
    #[derive(Copy, Eq)]
    pub enum RevokeReason {
        /// Somebody else may have it. Everything it ever signed becomes doubtful.
        Compromised,
        Replaced,
        Retired,
    }
    #[derive(Copy, Eq, Default)]
    pub enum KeyTrust {
        #[default] Unverified,
        /// The user compared fingerprints, or a trusted authority issued it.
        Verified,
        /// Never used for encrypting, and a signature made with it counts for as much as none by a key we
        /// do not know.
        Rejected,
    }
    #[derive(Copy, Eq)]
    pub enum KeySource { Own, Imported, Autocrypt, Wkd, Message }
}

// ───────────────────────────── Calendars ─────────────────────────────

dto! {
    /// Everything the side of the calendar shows.
    pub struct Calendars {
        /// In the order in which they were added.
        pub sources: Vec<CalendarSource>,
        /// By source, and there in the order of the server.
        pub calendars: Vec<Calendar>,
        /// Mail accounts whose calendars are not shown.
        pub offers: Vec<CalendarOffer>,
    }

    /// A mail account whose calendars are shown, or a server that was added for its calendars alone.
    pub struct CalendarSource {
        pub id: CalendarSourceId,
        /// `None` for a server that was added by itself.
        pub account_id: Option<AccountId>,
        /// The address of the account, or what the user calls the server.
        pub name: String,
        /// Where the calendars are, e.g. `caldav.example.com`.
        pub host: String,
        pub syncing: bool,
        /// Why nothing new comes from there at the moment. It is tried again without being asked, but
        /// for `Auth` the user has to do something.
        pub error: Option<ApiError>,
        pub last_sync: Option<Timestamp>,
    }

    pub struct Calendar {
        pub id: CalendarId,
        pub source_id: CalendarSourceId,
        pub name: String,
        /// Hex colour, from the server unless the user has chosen another one.
        pub color: String,
        /// Its events are shown and announced.
        pub visible: bool,
        /// If not, its events can only be looked at.
        pub writable: bool,
        /// New events go here. There is exactly one, if there is any that can be written to.
        pub is_default: bool,
        /// The server tells guests about changes by itself.
        pub schedules: bool,
    }

    /// The calendars of a mail account that could be shown.
    pub struct CalendarOffer {
        pub account_id: AccountId,
        /// The address of the account.
        pub name: String,
        pub access: CalendarAccess,
    }

    pub struct ConnectCalendarsReq {
        pub account_id: AccountId,
        /// The user has seen that the password of the account goes to this server as well. Without it, a
        /// server that is not the one of the mail is not signed in to.
        pub confirmed_host: Option<String>,
        /// From a finished `calendars.oauth_start`, where `access` is `Browser`.
        pub oauth_flow: Option<String>,
    }

    pub struct AddCalendarServerReq {
        /// What the user calls it. Empty: the name of the server.
        pub name: String,
        /// `https://…`, or only the name of a server.
        pub url: String,
        pub username: String,
        pub password: Secret,
    }

    pub struct UpdateCalendarSourceReq {
        pub source_id: CalendarSourceId,
        pub name: Option<String>,
        /// For a server that was added by itself. It is tried first.
        pub password: Option<Secret>,
    }

    pub struct CalendarSourceRef { pub source_id: CalendarSourceId }

    /// `None` changes nothing.
    pub struct UpdateCalendarReq {
        pub calendar_id: CalendarId,
        /// Only on this device, like the colour.
        pub name: Option<String>,
        pub color: Option<String>,
        pub visible: Option<bool>,
        /// `true` makes it the one for new events.
        pub is_default: Option<bool>,
    }

    pub struct EventListReq {
        /// Everything that takes place between these two, or in part. At most 400 days.
        pub from: Timestamp,
        pub until: Timestamp,
        /// Only events with all of these words. Empty: all.
        #[serde(default)]
        pub search: String,
    }

    pub struct EventPage {
        /// By beginning; whole days first.
        pub events: Vec<Occurrence>,
        /// There are more than can be shown.
        pub truncated: bool,
    }

    /// One time at which an event takes place.
    pub struct Occurrence {
        pub event_id: EventId,
        /// Which one of a series: when it would begin if it had never been moved. `None` if it does not
        /// repeat.
        pub instance: Option<Timestamp>,
        pub calendar_id: CalendarId,
        pub title: String,
        pub location: String,
        pub start: Timestamp,
        /// For whole days as in [`Invite`]: midnight UTC of the last day.
        pub end: Timestamp,
        pub all_day: bool,
        pub status: EventStatus,
        pub busy: bool,
        /// The user has been invited and has not said yes.
        pub my_response: Option<InviteResponse>,
        /// Somebody else has invited the user, so the time is not theirs to change.
        pub invited: bool,
        pub state: EventState,
    }

    #[derive(Copy, Eq)]
    pub struct EventRef {
        pub event_id: EventId,
        /// See [`Occurrence::instance`].
        pub instance: Option<Timestamp>,
    }

    /// Everything about one time at which an event takes place.
    pub struct EventDetail {
        pub event_id: EventId,
        pub instance: Option<Timestamp>,
        pub calendar_id: CalendarId,
        pub fields: EventFields,
        pub status: EventStatus,
        pub organizer: Option<Address>,
        pub attendees: Vec<InviteAttendee>,
        pub my_response: Option<InviteResponse>,
        /// The calendar can be written to, and nobody else has invited the user.
        pub can_edit: bool,
        /// The calendar can be written to.
        pub can_delete: bool,
        pub state: EventState,
        /// With `state: Conflict`: what the event is like on the server. `None`: it was deleted there.
        pub theirs: Option<EventFields>,
        /// Why the change has not arrived at the server.
        pub error: Option<ApiError>,
    }

    /// What the user can fill in.
    pub struct EventFields {
        pub title: String,
        pub location: String,
        /// Plain text.
        pub description: String,
        /// A web page, or empty.
        pub url: String,
        pub start: Timestamp,
        /// For whole days as in [`Invite`]: midnight UTC of the last day.
        pub end: Timestamp,
        pub all_day: bool,
        /// The time zone it was planned in, such as `Europe/Berlin`. The same event keeps its time there when
        /// clocks are changed. `None`: wherever the user is.
        pub zone: Option<String>,
        pub repeat: Repeat,
        /// Minutes before it begins, at most ten. Negative: after that.
        pub reminders: Vec<i32>,
        pub busy: bool,
        pub private: bool,
    }

    /// The usual ways to repeat something.
    pub struct RepeatRule {
        pub every: RepeatUnit,
        /// Every so many of them, from 1 to 999.
        pub interval: u32,
        /// With `Week`: on these days, 1 for Monday to 7 for Sunday. Empty: on that of the beginning.
        pub weekdays: Vec<u8>,
        /// With `Month`: on the same weekday, such as the second Tuesday, and not on the same date. The
        /// fifth one is always the last.
        pub same_weekday: bool,
        /// Midnight UTC of the last possible day.
        pub until: Option<Timestamp>,
        /// This many times in all. Not together with `until`.
        pub count: Option<u32>,
    }

    pub struct SaveEventReq {
        /// `None` creates one.
        pub event: Option<EventRef>,
        /// The other one if it is to be moved there.
        pub calendar_id: CalendarId,
        pub fields: EventFields,
        /// What the user began with. Fields that are the same in both have not been touched, so they keep
        /// what somebody else may have written into them meanwhile.
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional))]
        pub was: Option<EventFields>,
        /// For a series. `All` moves the others by as much as this one, and is the only choice if `repeat`
        /// has changed.
        pub scope: EventScope,
    }

    /// Only the time, as when it is dragged. All other fields stay.
    pub struct MoveEventReq {
        pub event: EventRef,
        pub start: Timestamp,
        pub end: Timestamp,
        pub all_day: bool,
        pub scope: EventScope,
    }

    pub struct DeleteEventReq { pub event: EventRef, pub scope: EventScope }

    pub struct SettleEventReq {
        pub event_id: EventId,
        /// The user's own version goes to the server; otherwise it is given up.
        pub keep_mine: bool,
    }

    pub struct EventSaved {
        pub event: EventRef,
        /// For `events.undo`, for some minutes.
        pub undo: Option<u32>,
    }

    pub struct UndoEventReq { pub undo: u32 }
}

/// How the calendars of a mail account can be reached.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CalendarAccess {
    /// With the sign-in of the account, at its own server.
    Ready,
    /// With the password of the account at another server, which the user has to agree to.
    Elsewhere { host: String },
    /// Its calendars need a sign-in of their own in the browser.
    Browser {
        provider: OAuthProvider,
        /// If not, a client id has to be entered in the settings first.
        available: bool,
    },
    /// It has not been looked for yet. `calendars.look` does that.
    Unknown,
    /// Nothing was found, or the provider has none. The sentence says what can be done.
    None { reason: String },
}

/// Whether and how an event repeats.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Repeat {
    Never,
    Rule(RepeatRule),
    /// In a way that cannot be edited here, in words. Sent back, it stays as it is.
    Other {
        text: String,
    },
}

dto! {
    #[derive(Copy, Eq)]
    pub enum RepeatUnit { Day, Week, Month, Year }
    #[derive(Copy, Eq)]
    pub enum EventScope {
        /// Only the one that `instance` names.
        This,
        All,
    }
    #[derive(Copy, Eq)]
    pub enum EventState {
        /// As on the server.
        Synced,
        /// The change is on its way.
        Waiting,
        /// It was changed here and elsewhere at the same time, and the user has to choose.
        Conflict,
    }
}

// ───────────────────────────── Events ─────────────────────────────

/// Pushed to the UI. Events say what became stale; the UI fetches what it currently shows.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AppEvent {
    /// Conversations were added, removed or changed. `thread_ids` is `None` if too many to list.
    ThreadsChanged {
        account_id: AccountId,
        mailbox_ids: Vec<MailboxId>,
        thread_ids: Option<Vec<ThreadId>>,
    },
    /// Only those that changed.
    Counts {
        counts: Vec<MailboxCount>,
        tabs: Vec<TabCount>,
    },
    /// The [`Coverage`] of some lists may have changed. Sent when a server search or the download of
    /// older mail ends, whether or not it brought anything.
    CoverageChanged {
        account_id: AccountId,
        error: Option<ApiError>,
    },
    MailboxesChanged,
    AccountsChanged,
    /// Also: what `rules.list` says about the filters on servers has changed.
    SettingsChanged,
    ContactsChanged,
    /// Sources, calendars or offers: ask `calendars.list` again.
    CalendarsChanged,
    /// Events were added, removed or changed: ask `events.list` again for what is on the screen.
    EventsChanged,
    /// A change of an event was refused by the server and has been taken back.
    EventFailed {
        title: String,
        error: ApiError,
    },
    /// The server has another version of an event that was changed here. The user has to choose; see
    /// [`EventState::Conflict`].
    EventConflict {
        event_id: EventId,
        title: String,
    },
    Sync {
        status: SyncStatus,
    },
    /// Show this notification. Settings, quiet hours, muting and rules have been applied, and the
    /// content is left out if the user wants that. At most one per account and sync; `more` counts
    /// the messages it does not mention. `sound`: it may be heard as well. A failed sending is shown
    /// during quiet hours, too, but in silence.
    Notify {
        kind: NotifyKind,
        account_id: AccountId,
        thread_id: ThreadId,
        title: String,
        body: String,
        more: u32,
        sound: bool,
    },
    /// Show this notification: an event is about to begin. Settings and quiet hours have been applied, as
    /// with `Notify`.
    Remind {
        event: EventRef,
        title: String,
        body: String,
        sound: bool,
    },
    Outbox {
        item: OutboxItem,
    },
    /// Edited, sent or deleted on another device or in another composer. A composer without unsaved
    /// changes reloads, or closes if it is `gone`; otherwise it asks.
    DraftChanged {
        draft_id: DraftId,
        gone: bool,
    },
    /// Keys were learned, looked up, generated, imported or removed: ask `compose.check_recipients`
    /// again.
    KeysChanged,
    /// The body arrived for a message that had `body_ready: false`.
    BodyReady {
        message_id: MessageId,
    },
    Oauth {
        flow: String,
        error: Option<ApiError>,
    },
    /// How far `mailboxes.export` is, in messages. At most four times a second.
    ExportProgress {
        done: u32,
        total: u32,
        waits: Option<Waits>,
    },
    /// The same for `mailboxes.import`.
    ImportProgress {
        done: u32,
        total: u32,
        waits: Option<Waits>,
    },
    /// The server refused a change that had already been shown, and it was rolled back.
    ActionFailed {
        account_id: AccountId,
        action: Action,
        thread_ids: Vec<ThreadId>,
        error: ApiError,
    },
    Locked,
    Unlocked,
    /// From a notification click or the tray.
    OpenThread {
        thread_id: ThreadId,
    },
    /// The same for an event.
    OpenEvent {
        event: EventRef,
    },
    /// From a `mailto:` link or the tray.
    OpenComposer {
        from: ComposeFrom,
    },
    /// From the shell: a numbered link in a message was clicked. See [`MessageBody::links`].
    FollowLink {
        href: String,
    },
    /// The window can come to the front for this.
    Focus,
}

dto! {
    #[derive(Copy, Eq)]
    pub enum NotifyKind { NewMail, SnoozeEnded, SendFailed }
}

dto! {
    /// Why work that takes long stands still. It goes on by itself.
    #[derive(Eq)]
    pub struct Waits {
        pub why: ApiError,
        /// When that will be, if the server has said so.
        pub until: Option<Timestamp>,
    }
}

// ───────────────────────────── Methods ─────────────────────────────

/// Used by methods without parameters or result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Empty {}

macro_rules! rpc_api {
    ($( $(#[doc = $doc:literal])* $name:literal => $f:ident($req:ty) -> $res:ty; )*) => {
        /// Implemented by the engine.
        #[async_trait::async_trait]
        pub trait Api: Send + Sync {
            $( $(#[doc = $doc])* async fn $f(&self, req: $req) -> ApiResult<$res>; )*
        }

        /// Every method name, in declaration order.
        pub const METHODS: &[&str] = &[$($name),*];

        /// Decode, call, encode. `params` may be empty or `null` for methods without parameters.
        pub async fn dispatch<A: Api + ?Sized>(api: &A, method: &str, params: &str) -> ApiResult<Box<RawValue>> {
            match method {
                $( $name => encode(&api.$f(decode::<$req>(method, params)?).await?), )*
                _ => Err(ApiError {
                    kind: ErrorKind::Invalid,
                    message: "unknown method".into(),
                    detail: None,
                    certificate: None,
                    server: None,
                }),
            }
        }

        /// The TypeScript side of the same list.
        #[cfg(feature = "ts")]
        pub fn ts_methods(cfg: &ts_rs::Config) -> String {
            use ts_rs::TS;
            let mut s = String::from("export interface Methods {\n");
            $(
                $( s.push_str(concat!("  /**", $doc, " */\n")); )*
                s.push_str(&format!("  {:?}: {{ req: {}; res: {} }};\n", $name, <$req as TS>::name(cfg), <$res as TS>::name(cfg)));
            )*
            s.push_str("}\n");
            s
        }

        /// Visit every type reachable from a method, to export its declaration.
        #[cfg(feature = "ts")]
        pub fn ts_visit(v: &mut impl ts_rs::TypeVisitor) {
            $( v.visit::<$req>(); v.visit::<$res>(); )*
            v.visit::<AppEvent>();
            v.visit::<ApiError>();
        }
    };
}

fn decode<T: serde::de::DeserializeOwned>(method: &str, params: &str) -> ApiResult<T> {
    let params = params.trim();
    let params = if params.is_empty() || params == "null" {
        "{}"
    } else {
        params
    };
    serde_json::from_str(params).map_err(|e| ApiError {
        kind: ErrorKind::Invalid,
        // Position only: the parameters can contain passwords and mail.
        message: format!(
            "bad parameters for {method} at line {} column {}",
            e.line(),
            e.column()
        ),
        detail: None,
        certificate: None,
        server: None,
    })
}

fn encode<T: Serialize>(v: &T) -> ApiResult<Box<RawValue>> {
    serde_json::value::to_raw_value(v).map_err(|_| ApiError {
        kind: ErrorKind::Internal,
        message: "could not encode the result".into(),
        detail: None,
        certificate: None,
        server: None,
    })
}

rpc_api! {
    // Application
    "app.bootstrap" => app_bootstrap(Empty) -> Bootstrap;
    "app.unlock" => app_unlock(UnlockReq) -> Bootstrap;
    /// Close the interface, not the engine: until `app.unlock` every method but that one,
    /// `app.bootstrap` and `app.reset` answers `Locked` and notifications lose their content, while
    /// syncing, snoozing and sending go on.
    "app.lock" => app_lock(Empty) -> Empty;
    /// `Auth` if `current` is wrong. `Unsupported` if it is to be removed and this system has no keychain
    /// that could hold the key instead.
    "app.set_passphrase" => app_set_passphrase(SetPassphraseReq) -> Empty;
    /// Erase everything on this device and start empty. Nothing changes on any server. Works in
    /// every state of the store: someone who forgot the passphrase has no other way out.
    "app.reset" => app_reset(Empty) -> Bootstrap;
    /// For the shell, before it exits: end undo periods, send what is due for at most `wait_secs`,
    /// and return what is still unsent, scheduled mail included, so that it can ask.
    "app.prepare_quit" => app_prepare_quit(PrepareQuitReq) -> Vec<OutboxItem>;
    /// Open a link from a message or the app in the browser, unless it looks deceptive. Only `http:`
    /// and `https:`, confirmed or not; the UI hands `mailto:` to the composer.
    "app.open_url" => app_open_url(OpenUrlReq) -> OpenUrlRes;
    "app.diagnostics" => app_diagnostics(Empty) -> Diagnostics;
    /// Takes all settings, so the caller sends one change after the other.
    "settings.set" => settings_set(Settings) -> Settings;
    /// Whether a mail server can be reached through this proxy, before it is saved: the one of the first
    /// account, or without accounts a public one. Nothing is sent to it but the start of TLS.
    "settings.try_proxy" => settings_try_proxy(ProxySettings) -> Empty;

    // Accounts
    /// Find out how to connect, from the address alone. `Invalid` if this is not an address,
    /// `Unsupported` if the provider lets no mail program in.
    "accounts.discover" => accounts_discover(DiscoverReq) -> Discovery;
    /// Look for Proton Mail Bridge on this computer. Takes a few seconds at most, asks nobody else, and sends
    /// nothing that is secret. That nothing was found is an answer and not an error.
    "accounts.find_bridge" => accounts_find_bridge(FindBridgeReq) -> BridgeSearch;
    /// Sign in to check the configuration, then save the account and start syncing. What was typed is tidied up
    /// first, so the account that comes back may have other settings than those that were asked for.
    "accounts.add" => accounts_add(AddAccountReq) -> Account;
    /// Changes to the connection are tidied up and checked in the same way before they are saved.
    "accounts.update" => accounts_update(UpdateAccountReq) -> Account;
    "accounts.reorder" => accounts_reorder(ReorderAccountsReq) -> Empty;
    /// Remove the account and all of its local data. Nothing changes on the server.
    "accounts.remove" => accounts_remove(AccountRef) -> Empty;
    /// Open the browser to sign in. `AppEvent::OAuth` tells when it is finished. The flow can then be
    /// used, again after a failure, until an `accounts.add` or `accounts.update` with it succeeds.
    /// One the engine does not know (any more) is `NotFound`.
    "accounts.oauth_start" => accounts_oauth_start(OAuthStartReq) -> OAuthStartRes;
    /// For setting up an account by hand, and for the page where client ids are entered.
    "accounts.oauth_providers" => accounts_oauth_providers(Empty) -> Vec<OAuthProviderInfo>;
    /// Give up every running `accounts.discover`, `accounts.add` and `accounts.update`. They answer
    /// `Cancelled` and have changed nothing. Too late once the account is saved.
    "accounts.cancel_setup" => accounts_cancel_setup(Empty) -> Empty;
    /// Forget a flow, finished or not, and take back a permission that was given (not at Google: that
    /// would end the sign-ins on the user's other computers as well). Never fails.
    "accounts.oauth_cancel" => accounts_oauth_cancel(OAuthFlowRef) -> Empty;
    /// Accept exactly this certificate for this server from now on, or stop doing so. That holds for all ports of
    /// the host, because one server usually answers at several. Only for a certificate the engine was shown since it
    /// started and that has `can_trust`; otherwise `Permission`.
    "accounts.trust_certificate" => accounts_trust_certificate(TrustCertificateReq) -> Empty;
    /// Answers at once; `AppEvent::Sync` tells how it goes.
    "accounts.sync_now" => accounts_sync_now(SyncNowReq) -> Empty;
    "accounts.quota" => accounts_quota(AccountRef) -> Option<Quota>;
    "accounts.vacation" => accounts_vacation(AccountRef) -> Vacation;
    "accounts.set_vacation" => accounts_set_vacation(SetVacationReq) -> Empty;
    /// An id that was deleted is restored under the same id, so that deleting can be undone. The same
    /// holds for templates and rules.
    "identities.save" => identities_save(Identity) -> Identity;
    "identities.delete" => identities_delete(IdentityRef) -> Empty;

    // Mailboxes
    "mailboxes.list" => mailboxes_list(Empty) -> Vec<Mailbox>;
    "mailboxes.create" => mailboxes_create(CreateMailboxReq) -> Mailbox;
    "mailboxes.update" => mailboxes_update(UpdateMailboxReq) -> Mailbox;
    /// Remove a label or folder with everything under it. Messages that are in no other mailbox go
    /// to Trash first, on every protocol; only then are the empty mailboxes deleted. The answer comes
    /// when that is done, which can take minutes.
    "mailboxes.delete" => mailboxes_delete(MailboxRef) -> Empty;
    /// Trash and Junk only. Permanent.
    "mailboxes.empty" => mailboxes_empty(MailboxRef) -> Empty;
    /// Write one mbox file per mailbox into a folder. Can take long, because what is not on this device
    /// is fetched; `AppEvent::ExportProgress` tells how far it is. One at a time, otherwise `Conflict`.
    "mailboxes.export" => mailboxes_export(ExportMailboxReq) -> SavedPaths;
    /// The running export answers `Cancelled`. Files that are complete stay.
    "mailboxes.cancel_export" => mailboxes_cancel_export(Empty) -> Empty;
    /// Put the mail in some files into a mailbox, on the server as well. It keeps its dates, and what the files
    /// say about read and starred; without a word about that it counts as read, and it is never announced as
    /// new. Answers when that is done, which takes a while: `AppEvent::ImportProgress` tells how far it is. One
    /// at a time, otherwise `Conflict`. An error says how many messages have been imported before it.
    "mailboxes.import" => mailboxes_import(ImportMailReq) -> ImportMailRes;
    /// The running import answers `Cancelled`. What has been imported stays.
    "mailboxes.cancel_import" => mailboxes_cancel_import(Empty) -> Empty;

    // Reading
    "threads.list" => threads_list(ListReq) -> ThreadPage;
    /// Also starts fetching every text of the conversation that is missing, in one go;
    /// `messages.body` waits for that.
    "threads.get" => threads_get(ThreadRef) -> ThreadDetail;
    /// Fetches the text from the server if it is not on this device yet.
    "messages.body" => messages_body(BodyReq) -> MessageBody;
    "messages.source" => messages_source(MessageRef) -> SourceRes;
    /// Save as .eml.
    "messages.export" => messages_export(ExportReq) -> SavedPaths;
    "messages.unsubscribe" => messages_unsubscribe(MessageRef) -> UnsubscribeRes;
    "messages.respond_invite" => messages_respond_invite(RespondInviteReq) -> RespondInviteRes;
    "messages.send_receipt" => messages_send_receipt(MessageRef) -> Empty;
    /// Download if necessary and open a read-only copy with the default application. A message is handed to the
    /// interface instead.
    "attachments.open" => attachments_open(OpenAttachmentReq) -> OpenAttachmentRes;
    "attachments.save" => attachments_save(SaveAttachmentsReq) -> SavedPaths;
    "senders.trust" => senders_trust(TrustSenderReq) -> Empty;
    "senders.block" => senders_block(BlockSenderReq) -> Empty;
    /// Everyone who is blocked or may show images.
    "senders.list" => senders_list(Empty) -> Vec<SenderEntry>;

    // Acting. Returns as soon as the change is stored locally; the server follows.
    "actions.apply" => actions_apply(ActionReq) -> ActionRes;
    "actions.undo" => actions_undo(UndoReq) -> Empty;
    "search.suggest" => search_suggest(SuggestReq) -> Vec<Suggestion>;
    /// [`Suggestion::Recent`] is not offered any more. Searching for it again remembers it again.
    "search.forget" => search_forget(ForgetSearchReq) -> Empty;

    // Writing
    /// An answer comes from the identity the message was sent to, a new message from the account that is
    /// asked for, or else from `Settings::default_account`.
    "compose.start" => compose_start(ComposeReq) -> Draft;
    "drafts.get" => drafts_get(DraftRef) -> Draft;
    /// `Conflict` if `rev` is not the stored one: it was changed elsewhere, and nothing was written.
    "drafts.save" => drafts_save(SaveDraftReq) -> SaveDraftRes;
    /// Undo brings it back, attachments included.
    "drafts.discard" => drafts_discard(DraftRef) -> ActionRes;
    "drafts.attach" => drafts_attach(AttachReq) -> DraftAttachment;
    "drafts.detach" => drafts_detach(DetachReq) -> Empty;
    /// `Conflict` as with `drafts.save`. `Crypto` if it cannot be protected as wanted, for one of the
    /// recipients or because the sender has no key (the copy in Sent is encrypted, too), and if
    /// something that was encrypted would go out readable.
    "compose.send" => compose_send(SendReq) -> SendRes;
    /// One answer for each address, in the same order, from the keys on this device at once. With
    /// `lookup`, and if `key_lookup` is on, missing keys are looked up behind it, which ends in
    /// `KeysChanged`.
    "compose.check_recipients" => compose_check_recipients(RecipientCheckReq) -> Vec<RecipientCheck>;
    "outbox.list" => outbox_list(Empty) -> Vec<OutboxItem>;
    /// Take a message back before it is sent, along with what `SendReq::archive` did. Returns the
    /// draft.
    "outbox.cancel" => outbox_cancel(OutboxRef) -> Draft;
    /// Send right away, or try again after a failure. If some recipients were rejected, only to them.
    "outbox.send_now" => outbox_send_now(OutboxRef) -> Empty;
    /// The user has dealt with it. `Uncertain`: it did arrive, so file the copy in Sent. `Sent` with
    /// `rejected` recipients: seen. Until then both stay in `outbox.list`, also across restarts.
    "outbox.settle" => outbox_settle(OutboxRef) -> Empty;
    "templates.save" => templates_save(Template) -> Template;
    "templates.delete" => templates_delete(TemplateRef) -> Empty;

    // Contacts
    /// For recipient fields: best matches first.
    "contacts.suggest" => contacts_suggest(ContactQuery) -> Vec<Contact>;
    "contacts.list" => contacts_list(ContactListReq) -> ContactPage;
    "contacts.save" => contacts_save(Contact) -> Contact;
    "contacts.delete" => contacts_delete(ContactRef) -> Empty;
    /// A vCard file, or a table (CSV) as other mail programs, address books and spreadsheets write them. What
    /// is in the file decides, not its name.
    "contacts.import" => contacts_import(ImportReq) -> ImportRes;
    /// Everybody of that kind, into a vCard file, or into a table if the name of the file ends in `.csv`.
    "contacts.export" => contacts_export(ExportContactsReq) -> Empty;

    // Filters
    "rules.list" => rules_list(Empty) -> Vec<Rule>;
    "rules.save" => rules_save(Rule) -> Rule;
    "rules.delete" => rules_delete(RuleRef) -> Empty;
    "rules.reorder" => rules_reorder(ReorderRulesReq) -> Empty;
    /// Apply to mail that is already here. Never forwards anything: that could not be undone.
    "rules.run" => rules_run(RuleRef) -> ActionRes;

    // Keys
    "keys.list" => keys_list(Empty) -> Vec<Key>;
    /// Fails if mail sent from this address elsewhere already carries another key: a second one
    /// would make mail unreadable there, so that one has to be imported instead.
    "keys.generate" => keys_generate(GenerateKeyReq) -> Key;
    /// `Auth` if a private key or a `.p12` file needs a password and got none or the wrong one.
    "keys.import" => keys_import(ImportKeyReq) -> ImportKeyRes;
    "keys.export" => keys_export(ExportKeyReq) -> ExportKeyRes;
    "keys.set_trust" => keys_set_trust(SetTrustReq) -> Empty;
    /// Of one of the user's own OpenPGP keys. Others learn of it with the next mail.
    "keys.set_expiry" => keys_set_expiry(KeyExpiryReq) -> Key;
    /// Declare one of the user's own OpenPGP keys invalid, for good. It still opens old mail. The UI
    /// offers to export the result afterwards, so that others can be told.
    "keys.revoke" => keys_revoke(RevokeKeyReq) -> Key;
    "keys.delete" => keys_delete(KeyRef) -> Empty;
    /// Ask the recipient's mail provider for their key (WKD), also if `Settings::key_lookup` is off. What
    /// is found is stored as unverified, as if it had come by itself.
    "keys.lookup" => keys_lookup(LookupKeyReq) -> Vec<Key>;

    // Calendars
    "calendars.list" => calendars_list(Empty) -> Calendars;
    /// Find out where the calendars of a mail account are. No password is sent for that.
    "calendars.look" => calendars_look(AccountRef) -> CalendarOffer;
    /// Open the browser to sign in for the calendars of an account; goes on like `accounts.oauth_start`.
    "calendars.oauth_start" => calendars_oauth_start(AccountRef) -> OAuthStartRes;
    /// Show the calendars of a mail account. Answers when they are listed; their events follow.
    "calendars.connect" => calendars_connect(ConnectCalendarsReq) -> CalendarSource;
    /// Show the calendars of a CalDAV server.
    "calendars.add_server" => calendars_add_server(AddCalendarServerReq) -> CalendarSource;
    "calendars.update_source" => calendars_update_source(UpdateCalendarSourceReq) -> CalendarSource;
    /// Take the calendars off this device. On the server nothing changes, and changes that have not
    /// arrived there are lost.
    "calendars.disconnect" => calendars_disconnect(CalendarSourceRef) -> Empty;
    "calendars.update" => calendars_update(UpdateCalendarReq) -> Calendar;
    /// Answers at once; `AppEvent::CalendarsChanged` tells how it goes.
    "calendars.sync_now" => calendars_sync_now(Empty) -> Empty;
    "events.list" => events_list(EventListReq) -> EventPage;
    "events.get" => events_get(EventRef) -> EventDetail;
    /// Stored at once, and sent to the server by and by, as everything below.
    "events.save" => events_save(SaveEventReq) -> EventSaved;
    "events.move" => events_move(MoveEventReq) -> EventSaved;
    "events.delete" => events_delete(DeleteEventReq) -> EventSaved;
    "events.undo" => events_undo(UndoEventReq) -> Empty;
    "events.settle" => events_settle(SettleEventReq) -> Empty;
}

dto! {
    pub struct IdentityRef { pub identity_id: IdentityId }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn method_names_are_unique_and_namespaced() {
        let mut seen = std::collections::HashSet::new();
        for m in METHODS {
            assert!(seen.insert(m), "{m} is declared twice");
            assert!(
                m.split_once('.')
                    .is_some_and(|(a, b)| !a.is_empty() && !b.is_empty()),
                "{m}"
            );
        }
    }

    #[test]
    fn settings_from_an_older_version_get_defaults() {
        let s: Settings = serde_json::from_str(r#"{"theme":"dark"}"#).unwrap();
        assert_eq!(
            s,
            Settings {
                theme: Theme::Dark,
                ..Settings::default()
            }
        );
    }

    #[test]
    fn parameter_errors_do_not_echo_the_input() {
        let e = decode::<UnlockReq>("app.unlock", r#"{"passphrase": hunter2}"#).unwrap_err();
        assert!(!e.message.contains("hunter2"), "{}", e.message);
    }
}
