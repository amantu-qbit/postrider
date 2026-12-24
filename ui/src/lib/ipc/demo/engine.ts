// A small in-memory stand-in for the engine. It follows the same rules as the real one closely
// enough to develop and test the interface, and to try it without an account.
import { createCalendar, type DemoCalendar } from './calendar';
import type {
  Account, AccountConfig, Action, ActionRes, Address, ApiError, AppEvent, Attachment, BodyLink, Bootstrap, Category, CertificateProblem, Contact, ContactKind, Coverage, CryptoScheme, Draft, DraftAttachment, Key, Mailbox,
  MailboxRole, Message, Methods, NotifyKind, OAuthClient, OAuthProviderInfo, OutboxItem, Rule, Security, SenderEntry, ServerConfig, Settings, StoreState, SyncStatus, TabCount, Target, Template, ThreadDetail, ThreadRow, Vacation, View,
} from '../api.gen';
import { filler, ME, people, threads as content, type DemoMessage, type Person, type Sender } from './data';
import { BRIDGE, capsOf, discover, exceptionKey, findBridge, signIn, type DemoBridge } from './discovery';
import * as years from './full';
import { LONG_LABEL, odd } from './odd';
import { evaluate } from './search';
import { fullDate } from '$lib/util/format';
import { suitsOlderMail } from '$lib/util/rule';

export type Handlers = { [M in keyof Methods]: (req: Methods[M]['req']) => Methods[M]['res'] | Promise<Methods[M]['res']> };

type Delivery = 'sent' | 'waiting' | 'failed' | 'uncertain' | 'rejected';
/** What a server or another device would do. `window.demo` in the demo build, for tests by hand and by script. */
export interface Puppets {
  /** An event was changed in two places, a server does not answer, a reminder was clicked. */
  calendar: Pick<DemoCalendar, 'conflict' | 'trouble' | 'remind'>;
  /** What happens to the next messages when their time comes. */
  delivery(...results: Delivery[]): void;
  /** A draft is edited, or with `null` deleted, on another device. */
  draftElsewhere(id: number, change: Partial<Draft> | null): void;
  /** Another device leaves a new draft on the server, in a conversation of this subject if there is one. */
  draftLeft(subject: string, html: string, to?: Address[]): void;
  receive(subject: string, body: string, from?: Address, to?: Address[]): void;
  /** Something has come that belongs to two conversations. They are one now, under the number of the second. */
  join(subject: string, other: string): void;
  /** `false`: the texts of a conversation are not on this device, and the server cannot be reached. `true`: they have come after all. */
  texts(subject: string, here: boolean): void;
  /** Of one account, or of all. */
  status(change: Partial<SyncStatus>, account?: number): void;
  /** As if an account or the settings had been set up like this. */
  stored(change: { account?: Partial<Account> & { id: number }; settings?: Partial<Settings> }): void;
  coverage(c: Coverage): void;
  /** Proton Mail Bridge is started, closed, or set up in another way. */
  bridge(change: Partial<DemoBridge>): void;
  /** So many conversations more are at the end of every list. They are only there to be scrolled through. */
  crowd(n: number): void;
  store(state: StoreState): void;
  /** The user is done in the browser, or it did not work. Without this it goes well after three seconds. */
  browser(error?: ApiError): void;
  /** As if they had been changed in another window. */
  settings(change: Partial<Settings>): void;
}

interface Msg {
  id: number; thread: number; account: number; boxes: Set<number>;
  from: Address; to: Address[]; cc: Address[]; bcc: Address[];
  date: number; subject: string; html: string; plain: boolean;
  unread: boolean; starred: boolean; outgoing: boolean;
  source: DemoMessage | null; attachments: Attachment[]; outbox: OutboxItem | null;
}
interface Thread {
  id: number; account: number; subject: string; important: boolean; muted: boolean;
  category: Category; snoozed: number | null; returned: number | null;
}
interface Pending { message: number; draft: Draft; restore: () => void; /** The user chose the time, and it has not come yet. */ chosen: boolean; timer?: ReturnType<typeof setTimeout> }

const HOUR = 3600;
const NONE: Security = { scheme: null, encrypted: false, decrypted: false, signature: 'none', signer: null, fingerprint: null, problem: null, signed_at: null };
const ROLES: [MailboxRole, string][] = [['inbox', 'Inbox'], ['drafts', 'Drafts'], ['sent', 'Sent'], ['archive', 'Archive'], ['junk', 'Spam'], ['trash', 'Trash']];
/** Many servers call them something else, and keep the others inside of the inbox. */
const SERVER_NAMES: [MailboxRole, string][] = [['inbox', 'INBOX'], ['drafts', 'Drafts'], ['sent', 'Sent Items'], ['archive', 'Archive'], ['junk', 'Junk E-mail'], ['trash', 'Deleted Items']];
const TABS: Category[] = ['primary', 'social', 'promotions', 'updates', 'forums'];
const LABELS: [number, string, string][] = [
  [1, 'Family', '#b4507a'], [1, 'Money', '#2f7d5b'], [1, 'Travel', '#3a6fb0'],
  [2, 'Code', '#6a5acd'], [2, 'Contracts', '#a8621b'], [2, 'Portolano', '#1f8a8a'],
];
const PGP_HEAD = '-----BEGIN PGP PUBLIC KEY BLOCK-----';
/** What only certificates have, and what follows from everything else. */
const PGP = { issuer: null, issuer_trusted: null, in_use: false } as const;
/** A day that is none. The rest of the query is looked for all the same, and the query is not remembered. */
const UNCLEAR = /\b(?:after|before):(?!\d)\S*/;
/** Stands for every picture on the disk, which nobody can read here. 160 by 100. */
const PICTURE = 'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAKAAAABkAQMAAAA7eKnMAAAABlBMVEWcxLgvfVteqcmDAAAAN0lEQVR42sXIMREAMAgAsfg33Rpg5J6M8QaiFKUoRSlKUYpSlKIUpShFKUqXaT9F6TLtp8u0nh+PvxkguaJ69QAAAABJRU5ErkJggg==';

export const defaults: Settings = {
  theme: 'system', density: 'default', reading_pane: 'off', conversations: true, category_tabs: true, undo_send_secs: 10,
  load_remote_images: 'ask', notifications: 'primary', notification_content: true, notification_sound: false, quiet_from: 0,
  quiet_until: 0, keyboard_shortcuts: true, after_archive: 'list', default_reply_all: false, mark_read_after: 0, offline_days: 90,
  close_to_tray: true, launch_at_login: false, auto_lock_minutes: 0, while_locked: 'keep_working', default_account: null, compose_plain_text: false,
  send_read_receipts: 'ask', attachment_reminder: true, proxy: null, oauth_clients: [], key_lookup: true, onboarding_done: true, recent_emoji: [], language: '',
  week_start: 'system', event_reminders: true, default_reminder: 10,
};
/** What a new account gets, unless another one has it already. */
const COLORS = ['#2f7d5b', '#1f8a8a', '#3a6fb0', '#6a5acd', '#8e4fb0', '#b4507a', '#b8443c', '#a8621b', '#8f7a14', '#5d7d2a', '#5a6b7a', '#7a5c4f'];

/** Those that let their users sign in through the browser. This build brings no client id along. */
export const oauthProviders = (clients: readonly OAuthClient[]): OAuthProviderInfo[] => {
  const of = (type: 'google' | 'microsoft' | 'fastmail', name: string, redirect_uri: string | null, guide_url: string | null): OAuthProviderInfo =>
    ({ provider: { type }, name, available: guide_url === null || clients.some((c) => c.provider.type === type), redirect_uri, guide_url });
  return [
    of('google', 'Google', null, 'https://support.google.com/cloud/answer/15549257'),
    of('microsoft', 'Microsoft', 'http://localhost', 'https://learn.microsoft.com/en-us/entra/identity-platform/quickstart-register-app'),
    of('fastmail', 'Fastmail', null, null),
  ];
};

const escape = (s: string) => s.replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c]!);
const strip = (h: string) => h.replace(/<style[\s\S]*?<\/style>/g, '').replace(/<[^>]+>/g, ' ').replace(/&nbsp;/g, ' ').replace(/&lt;/g, '<').replace(/&gt;/g, '>').replace(/&quot;/g, '"').replace(/&amp;/g, '&').replace(/\s+/g, ' ').trim();
const paragraphs = (s: string) => s.split('\n\n').map((p) => `<p>${escape(p).replaceAll('\n', '<br>')}</p>`).join('');
const now = () => Math.floor(Date.now() / 1000);
/** "Ada" for "Ada Lovelace" and for "Lovelace, Ada", where several people share a line. */
function short(name: string | null, email: string): string {
  if (name === null) return email.split('@')[0]!;
  const word = name.split(', ').at(-1)!.split(/\s+/).find((w) => !w.endsWith('.')) ?? '';
  // "The Morning Post" is not "The".
  return name.includes('@') || word.length < 2 || word.toLowerCase() === 'the' ? name : word;
}
const fail = (kind: ApiError['kind'], message: string, more: Partial<ApiError> = {}): never => { throw { kind, message, ...more } satisfies ApiError; };
const pause = (ms: number) => new Promise((r) => setTimeout(r, ms));

export function createEngine(emit: (e: AppEvent) => void, options: { empty?: boolean; full?: boolean; odd?: boolean; live?: boolean; store?: StoreState; language?: string } = {}): { handlers: Handlers; puppets: Puppets } {
  let seq = 1000;
  const id = () => ++seq;
  let settings: Settings;
  let store: StoreState = options.store ?? 'open';
  let passphrase: string | null = store === 'locked' ? 'demo' : null;
  const threads = new Map<number, Thread>();
  const messages = new Map<number, Msg>();
  const drafts = new Map<number, Draft>();
  /** Files of drafts, also of those that have not been saved yet. */
  const files = new Map<number, DraftAttachment[]>();
  const outbox = new Map<number, Pending>();
  const undo = new Map<number, () => void>();
  const vacation = new Map<number, Vacation>();
  const senders = new Map<string, SenderEntry>();
  const flows = new Map<string, ReturnType<typeof setTimeout>>();
  /** Certificates that were refused, and those the user accepted. */
  const shown = new Map<string, CertificateProblem>();
  const trusted = new Map<string, CertificateProblem>();
  let bridge = BRIDGE;
  const deliveries: Delivery[] = [];
  let mailboxes: Mailbox[] = [];
  let accounts: Account[] = [];
  let recent: string[] = [];
  let coverage: Coverage = 'complete';
  let crowd = 0;
  let status = new Map<number, SyncStatus>();
  let templates: Template[] = [];
  let rules: Rule[] = [];
  let contacts: Contact[] = [];
  let keys: Key[] = [];
  /** What `accounts.cancel_setup`, `mailboxes.cancel_export` and `mailboxes.cancel_import` give up. */
  type Long = 'setup' | 'export' | 'import';
  const running = new Map<Long, Set<() => void>>([['setup', new Set()], ['export', new Set()], ['import', new Set()]]);
  const cancel = (what: Long) => { for (const stop of running.get(what)!) stop(); };
  /** Something that takes a while, and that the user can give up meanwhile. */
  function busy(what: Long, ms: number): Promise<void> {
    return new Promise((done, stopped) => {
      const all = running.get(what)!;
      const timer = setTimeout(() => { all.delete(stop); done(); }, ms);
      const stop = () => { clearTimeout(timer); all.delete(stop); stopped({ kind: 'cancelled', message: 'This was cancelled' } satisfies ApiError); };
      all.add(stop);
    });
  }

  /** As on the first start. */
  function reset(): void {
    for (const p of outbox.values()) clearTimeout(p.timer);
    for (const m of [threads, messages, drafts, files, outbox, undo, vacation, senders, status]) m.clear();
    settings = { ...defaults, onboarding_done: false, language: options.language ?? '' };
    [mailboxes, accounts, recent, templates, rules, contacts, keys] = [[], [], [], [], [], [], []];
  }

  // ── Content ──

  const box = (mid: number, account_id: number, name: string, role: MailboxRole | null, color: string | null): Mailbox => ({
    id: mid, account_id, parent_id: null, name, role, kind: role ? 'folder' : 'label', color, position: mid, hidden: false, synced: true, selectable: true, can_rename: !role, can_delete: !role, total: 0, unread: 0,
  });
  /** Where mail is in folders, a label is only a mark on it. */
  function flat(aid: number, kind: Mailbox['kind'], parent: number | null): void {
    if (parent && kind === 'label' && !accounts.find((a) => a.id === aid)?.caps.multi_mailbox) fail('invalid', 'The labels of this account cannot contain others or be inside of one');
  }
  function makeAccount(aid: number, email: string, name: string, color: string, config: AccountConfig, display_name = ME.name, own_smtp_password = false): Account {
    (aid === 1 ? ROLES : SERVER_NAMES).forEach(([role, label], i) => mailboxes.push({ ...box(aid * 100 + i, aid, label, role, null), parent_id: aid !== 1 && role === 'archive' ? aid * 100 : null }));
    status.set(aid, { account_id: aid, state: 'idle', done: null, total: null, error: null, last_sync: now() });
    const signature_html = email === ME.work ? '<p>Robin Okafor<br>Tidewater Cartography</p>' : '';
    return {
      id: aid, email, name, color, enabled: true, position: aid, caps: capsOf(config), config, own_smtp_password, only_here: 0, certificate_exceptions: [],
      identities: [{ id: aid, account_id: aid, name: display_name, email, reply_to: null, signature_html, is_default: true, pgp_key: email === ME.work ? keys[0]!.fingerprint : null, smime_cert: null, sign_by_default: false, encrypt_when_possible: email === ME.work }],
    };
  }

  const role = (account: number, r: MailboxRole) => mailboxes.find((m) => m.account_id === account && m.role === r)!.id;
  const written = ([name, email]: Sender): Address => ({ name, email });
  const address = (p: Person | Sender, account: number): Address => (p === 'me' ? { name: ME.name, email: accounts.find((a) => a.id === account)!.email } : written(typeof p === 'string' ? people[p] : p));
  /** Conversations that have become part of another one. */
  const joined = new Map<number, number>();
  const thread = (tid: number): Thread => threads.get(joined.get(tid) ?? tid) ?? fail('not_found', 'This conversation no longer exists.');
  /** Messages that came attached to others and were opened. They are in no mailbox. */
  const enclosed = new Map<number, Msg>();
  const message = (mid: number): Msg => messages.get(mid) ?? fail('not_found', 'This message no longer exists.');
  const readable = (mid: number): Msg => enclosed.get(mid) ?? message(mid);
  const inThread = (tid: number) => [...messages.values()].filter((m) => m.thread === tid).sort((a, b) => a.date - b.date);
  const draftsIn = (tid: number) => [...drafts.values()].filter((d) => d.thread_id === tid);

  function newThread(account: number, subject: string, more: Partial<Thread> = {}): Thread {
    const t: Thread = { id: id(), account, subject, important: false, muted: false, category: 'primary', snoozed: null, returned: null, ...more };
    threads.set(t.id, t);
    return t;
  }
  function make(t: Pick<Thread, 'id' | 'account' | 'subject'>, m: DemoMessage, boxes: number[], date: number, unread: boolean): Msg {
    const mid = id();
    const isHtml = m.body.startsWith('<');
    return {
      id: mid, thread: t.id, account: t.account, boxes: new Set(boxes), from: address(m.from, t.account),
      to: (m.to ?? ['me']).map((p) => address(p, t.account)), cc: (m.cc ?? []).map((p) => address(p, t.account)), bcc: [],
      date, subject: t.subject, html: isHtml ? m.body : paragraphs(m.body), plain: !isHtml, unread, starred: false, outgoing: m.from === 'me', source: m, outbox: null,
      attachments: (m.attachments ?? []).map(([name, mime, size], i) => ({ message_id: mid, part: `${i + 2}`, name, mime, size, local: false, dangerous: /\.(exe|js|scr|bat|docm|iso)$/i.test(name), inline: false, preview_url: null })),
    };
  }
  function add(...as: Parameters<typeof make>): Msg {
    const msg = make(...as);
    messages.set(msg.id, msg);
    return msg;
  }

  function seed(first: { email: string; name: string; display_name: string; color: string | null; config: AccountConfig; own_smtp_password: boolean } | null): void {
    keys = [
      { scheme: 'open_pgp', fingerprint: '3F0A 6D21 88B4 C9E7 1D50  92AB 6E3C 07F1 D4A8 5B76', user_ids: [`${ME.name} <${ME.work}>`], emails: [ME.work], private: true, created: now() - 400 * 24 * HOUR, expires: null, revoked: false, algorithm: 'Ed25519', trust: 'verified', source: 'own', ...PGP },
      { scheme: 'open_pgp', fingerprint: '7C1B 9E40 52AF 0D3E 8B61  2F94 A7C0 3D18 E655 9B02', user_ids: ['Dana Whitlock <dana.whitlock@oldharbour.example>'], emails: ['dana.whitlock@oldharbour.example'], private: false, created: now() - 900 * 24 * HOUR, expires: now() + 300 * 24 * HOUR, revoked: false, algorithm: 'Ed25519', trust: 'verified', source: 'imported', ...PGP },
      { scheme: 'open_pgp', fingerprint: 'B2D4 77E0 1C6A 5F98 3E02  41CD 90AB 6F27 C813 E45D', user_ids: ['Kofi Mensah <kofi@mensah.example>'], emails: ['kofi@mensah.example'], private: false, created: now() - 200 * 24 * HOUR, expires: null, revoked: false, algorithm: 'Ed25519', trust: 'unverified', source: 'autocrypt', ...PGP },
    ];
    templates = [
      { id: 1, name: 'Proof approved', subject: 'Proof approved', html: '<p>Hi,</p><p>the proof is approved, please go ahead with the print run.</p>' },
      { id: 2, name: 'Out this week', subject: 'Away until Monday', html: '<p>Thank you for your message. I am away until Monday and will answer then.</p>' },
    ];
    contacts = (Object.entries(people) as [Person, readonly [string, string]][]).filter(([p]) => p !== 'fake')
      .map(([, [name, email]], i) => ({ id: i + 1, name, email, frequency: 60 - i * 2, last_contact: now() - i * 9 * HOUR, saved: i < 9, allow_images: false, blocked: false, category: null }));
    const imap = (email: string) => discover(email, []).candidates[0]!.config;
    accounts = [makeAccount(1, first?.email ?? ME.personal, first ? first.name || first.email : 'Personal', first ? (first.color ?? COLORS[0]!) : '#3a6fb0', first?.config ?? imap(ME.personal), first?.display_name, first?.own_smtp_password)];
    // An account that was just added is the only one, and has all the mail.
    const work = first ? 1 : 2;
    if (!first) accounts.push(makeAccount(work, ME.work, 'Tidewater', '#b8860b', { ...imap(ME.work), sieve: { host: 'imap.tidewater.example', port: 4190, tls: 'start_tls', username: ME.work, auth: 'auto' } }));
    const accountOf = (c: 'personal' | 'work') => (c === 'personal' ? 1 : work);
    LABELS.forEach(([account, name, color], i) => mailboxes.push(box(account * 100 + 20 + i, account === 2 ? work : account, name, null, color)));
    const label = (account: number, name: string) => mailboxes.find((m) => m.account_id === account && m.name === name)!.id;
    rules = [{ id: 1, name: 'Code review mail', enabled: true, account_id: work, query: 'from:codeberry.example', actions: [{ type: 'add_label', mailbox_id: label(work, 'Code') }], stop: false, position: 0, on_server: false, server_note: null }];
    if (options.full && !first) {
      for (const f of years.folders) {
        const b = { ...box(f.id, 2, f.name, null, null), kind: 'folder' as const, parent_id: f.parent, hidden: !!f.hidden, synced: f.synced ?? true, selectable: f.selectable ?? true };
        mailboxes.push(f.fixed ? { ...b, can_rename: false, can_delete: false } : b);
      }
      contacts.push(...years.contacts(10_000, now()));
      keys.push(...years.keys(now()));
      rules.push(...years.rules((name) => label(2, name)));
      for (const s of years.senders) senders.set(s.sender, s);
      contacts = contacts.map((c) => ({ ...c, blocked: !!senders.get(c.email)?.blocked, allow_images: !!senders.get(c.email)?.allow_images }));
    }

    const base = now();
    const bySubject = new Map<string, Thread>();
    if (options.odd) mailboxes.push(box(work * 100 + 40, work, LONG_LABEL, null, '#8a5a2b'));
    for (const c of options.odd ? [...content, ...odd] : content) {
      const account = accountOf(c.account);
      const t = newThread(account, c.subject, { important: !!c.important, category: c.category ?? 'primary', returned: c.returned ? base - Math.round(c.returned * HOUR) : null });
      bySubject.set(c.subject, t);
      const labels = (c.labels ?? []).map((l) => label(account, l));
      c.messages.forEach((m, i) => {
        const msg = add(t, m, [role(account, m.from === 'me' ? 'sent' : (c.place ?? 'inbox')), ...labels], base - Math.round(m.ago * HOUR), m.from !== 'me' && c.messages.length - i <= (c.unread ?? 0));
        if (c.starred && i === c.messages.length - 1) msg.starred = true;
      });
    }
    // Deterministic filler going back two years.
    let r = 7;
    const rnd = (n: number) => ((r = (r * 48271) % 2147483647) % n);
    for (let i = 0; i < 620; i++) {
      const f = filler[rnd(filler.length)]!;
      const account = accountOf(f.account);
      const t = newThread(account, f.subjects[rnd(f.subjects.length)]!.replace('{n}', String(20 + rnd(400))), { category: f.category });
      add(t, { from: f.from, ago: 0, body: f.body, unsubscribe: f.category === 'promotions' }, [role(account, rnd(3) ? 'inbox' : 'archive')], base - 130 * HOUR - i * 27 * HOUR - rnd(20 * HOUR), rnd(14) === 0);
    }

    // Something begun, something half answered, and something for tomorrow morning.
    const album = bySubject.get('Photos from grandmother’s album');
    if (album) keep({ ...answer(inThread(album.id)[0]!, false), html: '<p>The other eleven pages came through. I started with the hat,</p>' }, base - 3 * HOUR);
    keep({ ...blank(work), to: [address('luca', work)], subject: 'Offprints for the reading room', html: '<p>Dear Luca,</p><p>could we leave a few offprints of the harbour chart with the reading room? I am thinking of</p>' }, base - 20 * HOUR);
    const morning = new Date();
    morning.setDate(morning.getDate() + 1);
    morning.setHours(8, 0, 0, 0);
    submit({ ...blank(work), to: [address('yuki', work)], subject: 'Pilot books on Wednesday', html: '<p>Dear Yuki,</p><p>noon works for all of us. We will bring cotton gloves and our best behaviour.</p>' }, Math.floor(morning.getTime() / 1000), false, true);
  }

  // ── Views ──

  const isDrafts = (v: View) => (v.type === 'role' ? v.role === 'drafts' : v.type === 'mailbox' && mailboxes.find((b) => b.id === v.mailbox_id)?.role === 'drafts');
  const inScope = (v: View, account: number) =>
    v.type === 'mailbox' ? mailboxes.find((b) => b.id === v.mailbox_id)?.account_id === account : (v.account_id === null || v.account_id === account) && !!accounts.find((a) => a.id === account)?.enabled;
  /** To be sent at a time the user chose. */
  const chosen = (m: Msg) => m.outbox !== null && !!outbox.get(m.outbox.id)?.chosen;

  function visible(m: Msg, v: View): boolean {
    const t = threads.get(m.thread)!;
    const has = (r: MailboxRole) => m.boxes.has(role(m.account, r));
    if (v.type === 'mailbox') return m.boxes.has(v.mailbox_id) && !(t.snoozed !== null && v.mailbox_id === role(m.account, 'inbox'));
    if (!inScope(v, m.account)) return false;
    const gone = has('trash') || has('junk');
    switch (v.type) {
      case 'role':
        if (v.role === 'flagged') return m.starred && !gone;
        if (v.role === 'important') return t.important && !gone;
        if (v.role === 'all') return !gone;
        return has(v.role) && (v.role !== 'inbox' || (t.snoozed === null && (v.category === null || t.category === v.category)));
      case 'starred': return m.starred && !gone;
      case 'snoozed': return t.snoozed !== null;
      case 'scheduled': return chosen(m);
      case 'outbox': return m.outbox !== null && !chosen(m);
      case 'all': return !gone;
      case 'search': return matches(m, v.query.replace(UNCLEAR, ''));
    }
  }

  function matches(m: Msg, query: string): boolean {
    const t = threads.get(m.thread)!;
    const names = [...m.boxes].map((b) => mailboxes.find((x) => x.id === b)!);
    let anywhere = false;
    const text = (s: string, q: string) => s.toLowerCase().includes(q);
    const who = (a: Address[]) => a.map((x) => `${x.name ?? ''} ${x.email}`).join(' ');
    /** What has a name of its own in the language. In quotes it is the name of a label, whatever it says. */
    const places: Record<string, () => boolean> = {
      ...Object.fromEntries(ROLES.map(([r]) => [r, () => names.some((b) => b.role === r)])), spam: () => names.some((b) => b.role === 'junk'), bin: () => names.some((b) => b.role === 'trash'),
      starred: () => m.starred, important: () => t.important, snoozed: () => t.snoozed !== null, muted: () => t.muted, unread: () => m.unread,
    };
    const called = (b: Mailbox, q: string) => {
      const plain = (s: string) => s.replace(/[-_]/g, ' ').toLowerCase();
      const path = [b.name];
      for (let up = b.parent_id; up !== null; ) { const parent = mailboxes.find((x) => x.id === up)!; path.unshift(parent.name); up = parent.parent_id; }
      return [b.name, path.join('/')].some((n) => plain(n) === plain(q));
    };
    const ok = evaluate(query, (op, q, quoted) => {
      let hit: boolean;
      switch (op) {
        case 'from': hit = q === 'me' ? m.outgoing : text(who([m.from]), q); break;
        case 'to': hit = text(who([...m.to, ...m.cc]), q); break;
        case 'subject': hit = text(m.subject, q); break;
        case 'has': hit = q === 'attachment' && m.attachments.length > 0; break;
        case 'filename': hit = m.attachments.some((a) => text(a.name, q)); break;
        case 'is': hit = q === 'read' ? !m.unread : (places[q]?.() ?? false); break;
        case 'category': hit = t.category === q; break;
        case 'label': case 'in':
          if (!quoted && op === 'in' && (q === 'anywhere' || q === 'read')) { anywhere ||= q === 'anywhere'; return q === 'anywhere' || !m.unread; }
          if (!quoted && ['trash', 'bin', 'spam', 'junk'].includes(q)) anywhere = true;
          hit = (quoted ? undefined : places[q]?.()) ?? names.some((b) => called(b, q)); break;
        case 'larger': hit = m.attachments.reduce((n, a) => n + a.size, 0) > parseFloat(q) * (q.endsWith('m') ? 1e6 : q.endsWith('k') ? 1e3 : 1); break;
        case 'older_than': case 'newer_than': {
          const days = parseFloat(q) * ({ d: 1, w: 7, m: 30, y: 365 }[q.at(-1)!] ?? 1);
          hit = (now() - m.date > days * 24 * HOUR) === (op === 'older_than'); break;
        }
        default: hit = text(`${m.subject} ${who([m.from, ...m.to, ...m.cc])} ${strip(m.html)} ${m.attachments.map((a) => a.name).join(' ')}`, q);
      }
      return hit;
    });
    return ok && (anywhere || !names.some((b) => b.role === 'trash' || b.role === 'junk'));
  }

  /** What a list shows: conversations, or single messages where they wait to be sent. */
  function select(v: View, upTo = Infinity): { t: Thread; date: number; m?: Msg }[] {
    if (v.type === 'scheduled' || v.type === 'outbox') {
      return [...messages.values()].filter((m) => visible(m, v)).map((m) => ({ t: threads.get(m.thread)!, date: m.outbox!.send_at, m })).sort((a, b) => a.date - b.date || a.m.outbox!.id - b.m.outbox!.id);
    }
    const best = new Map<number, number>();
    const put = (tid: number, date: number) => best.set(tid, Math.max(best.get(tid) ?? 0, date));
    const inbox = v.type === 'role' && v.role === 'inbox';
    if (isDrafts(v)) for (const d of drafts.values()) { if (inScope(v, d.account_id)) put(d.thread_id!, d.updated_at); }
    for (const m of messages.values()) if (m.id <= upTo && visible(m, v)) put(m.thread, Math.max(m.date, inbox ? (threads.get(m.thread)!.returned ?? 0) : 0));
    return [...best].map(([tid, date]) => ({ t: threads.get(tid)!, date })).sort((a, b) => b.date - a.date || b.t.id - a.t.id);
  }

  /** `m`: the message this line is about, where each has one of its own. */
  function row(t: Thread, v: View, m?: Msg): ThreadRow {
    const shown = inThread(t.id).filter((x) => visible(x, v));
    // The rest of the conversation is not in the trash.
    const all = v.type === 'role' && (v.role === 'trash' || v.role === 'junk') ? shown : inThread(t.id);
    const last = m ?? shown.at(-1) ?? all.at(-1);
    const draft = draftsIn(t.id).at(-1);
    /** Left by another device, so it is a message like others. */
    const left = isDrafts(v) && !draft ? shown.at(-1) : undefined;
    const waiting = m ?? all.findLast((x) => x.outbox !== null);
    const recipients = m !== undefined || (v.type === 'role' && v.role === 'sent');
    const seen = new Map<string, { name: string; email: string; unread: boolean; known: string | null }>();
    const meet = (a: Address, unread: boolean) => {
      const p = seen.get(a.email);
      if (p) p.unread ||= unread;
      else seen.set(a.email, { name: accounts.some((x) => x.email === a.email) ? 'me' : (a.name ?? a.email), email: a.email, unread, known: a.name });
    };
    if (isDrafts(v) || !last) for (const a of (left ?? draft)?.to ?? []) meet(a, false);
    else for (const x of m ? [m] : recipients ? shown : all) for (const a of recipients ? x.to : [x.from, ...(x.source?.others ?? []).map(written)]) meet(a, x.unread);
    const parts = all.flatMap((x) => x.attachments);
    const own = isDrafts(v) || !last;
    return {
      id: t.id, account_id: t.account, subject: own && draft ? draft.subject : ((m ?? all[0])?.source?.inner ?? m?.subject ?? t.subject), snippet: strip(own && draft ? draft.html : last!.html).slice(0, 180),
      people: [...seen.values()].map(({ known, ...p }) => (seen.size > 1 && p.name !== 'me' ? { ...p, name: short(known, p.email) } : p)),
      message_count: all.length, unread_count: all.filter((x) => x.unread).length, starred: all.some((x) => x.starred), important: t.important, muted: t.muted,
      date: own && draft ? draft.updated_at : (m?.outbox?.send_at ?? last!.date), returned_at: t.returned, label_ids: labelIds(all, v), category: t.category,
      attachments: parts.slice(0, 3).map(({ message_id, part, name, mime, dangerous }) => ({ message_id, part, name, mime, dangerous })), attachment_count: own && draft ? draft.attachments.length : parts.length,
      draft_id: draft?.id ?? null, outbox_id: waiting?.outbox?.id ?? null, snoozed_until: t.snoozed, scheduled_at: waiting && chosen(waiting) ? waiting.outbox!.send_at : null,
      encrypted: all.some((x) => x.source?.security?.encrypted), invite: all.some((x) => x.source?.invite),
    };
  }
  /** Mailboxes that are worth a label: not those that go without saying, nor the one that is open. */
  function labelIds(all: Msg[], v: View | null): number[] {
    const ids = new Set(all.flatMap((m) => [...m.boxes]));
    const open = (b: Mailbox) => (v?.type === 'mailbox' ? v.mailbox_id === b.id : v?.type === 'role' && v.role === b.role);
    return mailboxes.filter((b) => ids.has(b.id) && !b.hidden && !open(b) && !['all', 'flagged', 'important', 'sent', 'drafts', 'archive'].includes(b.role ?? '')).map((b) => b.id);
  }

  const fresh = (t: Thread) => inThread(t.id).some((m) => m.unread);
  function tabs(): TabCount[] {
    return accounts.flatMap((a) => TABS.map((category) => {
      const hits = select({ type: 'role', role: 'inbox', account_id: a.id, category });
      const unread = hits.filter((h) => fresh(h.t));
      const names = unread.slice(0, 12).map((h) => { const from = inThread(h.t.id).filter((m) => m.unread).at(-1)!.from; return from.name ?? from.email; });
      return { account_id: a.id, category, total: hits.length, unread: unread.length, senders: [...new Set(names)].slice(0, 3) };
    }));
  }
  function counts(): void {
    const by = new Map(mailboxes.map((b) => [b.id, { total: new Set<number>(), unread: new Set<number>() }]));
    for (const m of messages.values()) {
      const snoozed = threads.get(m.thread)!.snoozed !== null;
      for (const b of m.boxes) {
        const c = by.get(b);
        if (!c || (snoozed && b === role(m.account, 'inbox'))) continue;
        c.total.add(m.thread);
        if (m.unread) c.unread.add(m.thread);
      }
    }
    for (const d of drafts.values()) by.get(role(d.account_id, 'drafts'))?.total.add(d.thread_id!);
    mailboxes = mailboxes.map((b) => ({ ...b, total: by.get(b.id)!.total.size, unread: by.get(b.id)!.unread.size }));
  }
  function changed(ids: Iterable<number>): void {
    counts();
    emit({ type: 'counts', counts: mailboxes.map((b) => ({ mailbox_id: b.id, total: b.total, unread: b.unread })), tabs: tabs() });
    const byAccount = new Map<number, number[]>();
    for (const t of ids) { const a = threads.get(t)?.account ?? accounts[0]?.id ?? 0; byAccount.set(a, [...(byAccount.get(a) ?? []), t]); }
    if (byAccount.size === 0) for (const a of accounts) byAccount.set(a.id, []);
    for (const [account_id, thread_ids] of byAccount) emit({ type: 'threads_changed', account_id, mailbox_ids: mailboxes.filter((b) => b.account_id === account_id).map((b) => b.id), thread_ids: thread_ids.length ? thread_ids : null });
  }

  // ── Actions ──

  function resolve(target: Target): Msg[] {
    if (target.type === 'messages') return target.ids.map(message);
    const upTo = target.type === 'threads' ? Infinity : target.up_to;
    const ids = new Set(target.type === 'threads' ? target.ids : target.type === 'open' ? [target.id] : select(target.view, upTo).map((s) => s.t.id));
    return [...messages.values()].filter((m) => ids.has(m.thread) && m.id <= upTo && m.outbox === null);
  }
  function snapshot(affected: Msg[]): () => void {
    const ms = affected.map((m) => ({ m, boxes: new Set(m.boxes), unread: m.unread, starred: m.starred }));
    const ts = [...new Set(affected.map((m) => m.thread))].map((t) => ({ ...threads.get(t)! }));
    return () => {
      for (const s of ms) { messages.set(s.m.id, s.m); Object.assign(s.m, { boxes: s.boxes, unread: s.unread, starred: s.starred }); }
      for (const t of ts) threads.set(t.id, t);
    };
  }
  const undoable = (work: () => void): number => { const token = id(); undo.set(token, work); return token; };
  /** Out of inbox, trash and spam, and into `to` if given. Sent mail stays in Sent. */
  function place(m: Msg, to: MailboxRole | null): void {
    for (const r of ['inbox', 'archive', 'junk', 'trash'] as const) m.boxes.delete(role(m.account, r));
    if (to === 'trash' || to === 'junk') for (const r of ['sent', 'drafts'] as const) m.boxes.delete(role(m.account, r));
    if (to && !(m.outgoing && (to === 'archive' || to === 'inbox'))) m.boxes.add(role(m.account, to));
    if (m.outgoing && to !== 'trash' && to !== 'junk') m.boxes.add(role(m.account, 'sent'));
  }
  /** Labels and places mean other actions if they are those of the inbox and the like, and not everything can be taken out of where it is. */
  function meant(affected: Msg[], action: Action): Action {
    if (!('mailbox_id' in action)) return action;
    const b = mailboxes.find((x) => x.id === action.mailbox_id) ?? fail('not_found', 'This mailbox no longer exists');
    if (affected.some((m) => m.account !== b.account_id)) fail('invalid', 'Messages can only be moved within their account');
    if (action.type !== 'move' && b.kind === 'folder' && !accounts.find((a) => a.id === b.account_id)!.caps.multi_mailbox) fail('unsupported', 'In this account, a message can only be in one folder');
    if (action.type === 'remove_label') return b.role === 'inbox' ? { type: 'archive' } : action;
    return b.role === 'trash' || b.role === 'junk' ? { type: b.role } : b.role === 'inbox' ? { type: 'move_to_inbox' } : action;
  }
  function wake(t: Thread, unread: boolean): void {
    if (threads.get(t.id)?.snoozed === null) return;
    const live = thread(t.id);
    Object.assign(live, { snoozed: null, returned: now() });
    const last = inThread(live.id).filter((m) => !m.outgoing).at(-1);
    if (last && unread) last.unread = true;
    changed([live.id]);
    notify('snooze_ended', live, last?.from.name ?? 'Snoozed mail');
  }
  /** Nothing is said during quiet hours but that something was not sent, and that without a sound. */
  function notify(kind: NotifyKind, t: Thread, title: string): void {
    const { quiet_from: from, quiet_until: until } = settings;
    const [hour, minute] = [new Date().getHours(), new Date().getMinutes()];
    const time = hour * 60 + minute;
    const quiet = from <= until ? time >= from && time < until : time >= from || time < until;
    if (kind !== 'send_failed' && (quiet || settings.notifications === 'off')) return;
    emit({ type: 'notify', kind, account_id: t.account, thread_id: t.id, title, body: t.subject, more: 0, sound: settings.notification_sound && !quiet });
  }
  function apply(affected: Msg[], asked: Action): ActionRes {
    const action = meant(affected, asked);
    const tids = new Set(affected.map((m) => m.thread));
    const restore = snapshot(affected);
    const looks = (t: number) => JSON.stringify([threads.get(t), affected.filter((m) => m.thread === t && messages.has(m.id)).map((m) => [[...m.boxes].sort(), m.unread, m.starred])]);
    const before = new Map([...tids].map((t) => [t, looks(t)]));
    const each = (f: (t: Thread) => void) => tids.forEach((t) => f(threads.get(t)!));
    const newest = (t: Thread) => affected.filter((m) => m.thread === t.id).sort((a, b) => b.date - a.date);
    /** Whose mail goes to another tab from now on, and where it went before. */
    const taught = new Map<string, Category | null>();
    const learned = new Set<number>();
    const teach = (email: string, category: Category | null) => (contacts = contacts.map((c) => (c.email === email ? { ...c, category } : c)));
    switch (action.type) {
      case 'archive': affected.forEach((m) => place(m, 'archive')); each((t) => (t.snoozed = t.returned = null)); break;
      case 'mute': affected.forEach((m) => place(m, 'archive')); each((t) => (t.muted = true)); break;
      case 'unmute': each((t) => (t.muted = false)); break;
      case 'move_to_inbox': case 'not_junk': affected.forEach((m) => place(m, 'inbox')); break;
      case 'trash': affected.forEach((m) => place(m, 'trash')); break;
      case 'junk': affected.forEach((m) => place(m, 'junk')); break;
      case 'delete_forever': affected.forEach((m) => messages.delete(m.id)); break;
      case 'mark_read': affected.forEach((m) => (m.unread = false)); each((t) => (t.returned = null)); break;
      case 'mark_unread': each((t) => { const last = newest(t).find((m) => !m.outgoing); if (last) last.unread = true; }); break;
      case 'star': each((t) => (newest(t)[0]!.starred = true)); break;
      case 'unstar': affected.forEach((m) => (m.starred = false)); break;
      case 'important': each((t) => (t.important = true)); break;
      case 'not_important': each((t) => (t.important = false)); break;
      case 'move': affected.forEach((m) => { place(m, null); m.boxes.add(action.mailbox_id); }); break;
      case 'add_label': affected.forEach((m) => m.boxes.add(action.mailbox_id)); break;
      case 'remove_label': affected.forEach((m) => m.boxes.delete(action.mailbox_id)); break;
      case 'snooze': each((t) => {
        if (action.until <= now()) fail('invalid', 'This time has passed.');
        t.snoozed = action.until;
        const wait = (action.until - now()) * 1000;
        if (wait < 2 ** 31) setTimeout(() => { if (threads.get(t.id)?.snoozed === action.until) wake(t, true); }, wait);
      }); break;
      case 'unsnooze': each((t) => (t.snoozed = null)); break;
      case 'set_category': each((t) => {
        t.category = action.category;
        const from = newest(t).find((m) => !m.outgoing)?.from;
        const known = contacts.find((c) => c.email === from?.email);
        if (!action.always || !from || known?.category === action.category) return;
        if (!known) contacts = [...contacts, { id: id(), name: from.name ?? '', email: from.email, frequency: 0, last_contact: null, saved: false, allow_images: false, blocked: false, category: null }];
        taught.set(from.email, known?.category ?? null);
        teach(from.email, action.category);
        learned.add(t.id);
      }); break;
    }
    // What was like that already is not counted, and there is nothing to undo about it.
    const touched = [...before].filter(([t, was]) => was !== looks(t) || learned.has(t)).map(([t]) => t);
    if (touched.length === 0) return { undo: null, count: 0, error: null };
    changed(touched);
    return { undo: action.type === 'delete_forever' ? null : undoable(() => { restore(); for (const [email, was] of taught) teach(email, was); changed(touched); }), count: touched.length, error: null };
  }

  // ── Writing ──

  const signature = (html: string) => (html ? `<div class="pr-signature">${html}</div>` : '');
  /** What there is to say already takes the place of the line to write on, and leaves the one above the signature. */
  const after = (text: string, opening: string) => text + opening.replace(/^<div><br><\/div>(?=<div><br><\/div>)/, '');
  function blank(account_id: number | null): Draft {
    const a = accounts.find((x) => x.id === account_id) ?? accounts.find((x) => x.id === settings.default_account) ?? accounts[0] ?? fail('invalid', 'Add an account first.');
    const identity = a.identities.find((i) => i.is_default) ?? a.identities[0]!;
    return {
      id: id(), rev: 0, account_id: a.id, identity_id: identity.id, related: null, thread_id: null, kind: 'new', to: [], cc: [], bcc: [], subject: '',
      html: `<div><br></div>${identity.signature_html && '<div><br></div>'}${signature(identity.signature_html)}`, quote_html: null, quote_encrypted: false, plain_text: settings.compose_plain_text, attachments: [],
      sign: identity.sign_by_default, encrypt: false, scheme: 'open_pgp', crypto_chosen: false, request_receipt: false, high_priority: false, on_server: false, updated_at: now(),
    };
  }
  const mine = (a: Address) => accounts.some((x) => x.identities.some((i) => i.email === a.email));
  const prefixed = (prefix: string, s: string) => (s.toLowerCase().startsWith(prefix.toLowerCase()) ? s : `${prefix} ${s}`);
  const quoteOf = (m: Msg) => `<div class="gmail_attr">On ${fullDate(m.date)}, ${escape(m.from.name ?? m.from.email)} wrote:</div><blockquote type="cite">${m.html}</blockquote>`;
  function answer(m: Msg, all: boolean): Draft {
    const to = m.outgoing ? m.to : [m.from];
    return {
      ...blank(m.account), kind: all ? 'reply_all' : 'reply', related: m.id, thread_id: m.thread, to, cc: all ? [...m.to, ...m.cc].filter((a) => !mine(a) && !to.some((x) => x.email === a.email)) : [],
      subject: prefixed('Re:', m.source?.inner ?? m.subject), quote_html: quoteOf(m), quote_encrypted: secret(m), encrypt: secret(m),
    };
  }
  const secret = (m: Msg) => !!m.source?.security?.encrypted;
  const copied = (a: Attachment): DraftAttachment => ({ id: `${id()}`, name: a.name, mime: a.mime, size: a.size, content_id: null, preview_url: null, was_encrypted: secret(message(a.message_id)) });
  /** Drafts that began on another device, with the message they replace. */
  const adopted = new Map<number, Msg>();
  function replace(draft: number): () => void {
    const m = adopted.get(draft);
    if (!m) return () => {};
    adopted.delete(draft);
    messages.delete(m.id);
    return () => { messages.set(m.id, m); adopted.set(draft, m); };
  }
  function keep(d: Draft, at = now()): Draft {
    replace(d.id);
    const t = d.thread_id !== null && threads.has(d.thread_id) ? thread(d.thread_id) : newThread(d.account_id, d.subject);
    if (inThread(t.id).length === 0) t.subject = d.subject;
    const saved: Draft = { ...d, thread_id: t.id, rev: d.rev + 1, updated_at: at, attachments: files.get(d.id) ?? [], on_server: onServer(d) };
    drafts.set(saved.id, saved);
    return saved;
  }
  /** What the user has written, without what the engine knows by itself. */
  const words = (d: Draft) => JSON.stringify(Object.entries({ ...d, rev: 0, thread_id: 0, attachments: 0, updated_at: 0, on_server: 0 }).sort(([a], [b]) => (a < b ? -1 : 1)));
  /** Without a key of one's own, what is meant to be secret cannot be uploaded. */
  const onServer = (d: Draft) => {
    if (status.get(d.account_id)?.state === 'offline') return false;
    const me = accounts.flatMap((a) => a.identities).find((i) => i.id === d.identity_id)?.email ?? '';
    return !(d.encrypt || d.quote_encrypted || (files.get(d.id) ?? []).some((a) => a.was_encrypted)) || !!keyFor(me, d.scheme)?.private;
  };
  /** What was stored without a connection goes to the server now. */
  function upload(account: number): void {
    for (const d of drafts.values()) if (d.account_id === account && !d.on_server && onServer(d)) {
      drafts.set(d.id, { ...d, on_server: true });
      emit({ type: 'draft_changed', draft_id: d.id, gone: false });
    }
  }
  function guardRevision(d: Draft): void {
    const stored = drafts.get(d.id);
    if ((stored?.rev ?? 0) !== d.rev) fail('conflict', stored ? 'This draft was changed on another device.' : 'This draft was sent or deleted on another device.');
  }

  function submit(d: Draft, send_at: number, archive: boolean, chosen: boolean): OutboxItem {
    replace(d.id);
    const t = d.thread_id !== null && threads.has(d.thread_id) ? thread(d.thread_id) : newThread(d.account_id, d.subject);
    const others = inThread(t.id);
    const restore = archive ? snapshot(others) : () => {};
    if (archive) others.forEach((m) => place(m, 'archive'));
    const m = add(t, { from: 'me', ago: 0, body: '<' }, [], now(), false);
    const item: OutboxItem = { id: id(), account_id: d.account_id, thread_id: t.id, to: d.to, subject: d.subject, state: 'scheduled', send_at, attempts: 0, error: null, rejected: [] };
    const attachments = (files.get(d.id) ?? []).map((a, i): Attachment => ({ message_id: m.id, part: `${i + 2}`, name: a.name, mime: a.mime, size: a.size, local: true, dangerous: false, inline: a.content_id !== null, preview_url: a.preview_url }));
    const text = d.html.replace(/src="cid:([^"]+)"/g, (whole, cid: string) => { const a = files.get(d.id)?.find((x) => x.content_id === cid); return a?.preview_url ? `src="${a.preview_url}"` : whole; });
    Object.assign(m, {
      to: d.to, cc: d.cc, bcc: d.bcc, subject: d.subject, plain: true, outbox: item, attachments, html: text + (d.quote_html ? `<details class="pr-quote"><summary>•••</summary>${d.quote_html}</details>` : ''),
      source: { from: 'me', ago: 0, body: '', security: d.encrypt ? { scheme: d.scheme, encrypted: true, decrypted: true, signature: d.sign ? 'trusted' : 'none', signer: d.sign ? ME.name : null } : {} },
    });
    drafts.delete(d.id);
    const entry: Pending = { message: m.id, draft: d, restore, chosen };
    outbox.set(item.id, entry);
    const wait = Math.max(0, send_at - now()) * 1000;
    if (wait < 2 ** 31) entry.timer = setTimeout(() => deliver(item.id), wait);
    return item;
  }
  function deliver(oid: number): void {
    const p = outbox.get(oid);
    const m = p && messages.get(p.message);
    if (!p || !m?.outbox) return;
    clearTimeout(p.timer);
    p.chosen = false;
    const next = deliveries.shift() ?? 'sent';
    // A server that refuses every recipient refuses the message.
    const result = next === 'rejected' && m.to.length + m.cc.length + m.bcc.length < 2 ? 'failed' : next;
    const update = (change: Partial<OutboxItem>) => {
      m.outbox = { ...m.outbox!, ...change, attempts: m.outbox!.attempts + 1 };
      emit({ type: 'outbox', item: m.outbox });
    };
    if (result === 'waiting') update({ state: 'waiting', send_at: now() + 90, error: { kind: 'network', message: 'The server for outgoing mail cannot be reached.' } });
    else if (result === 'failed') update({ state: 'failed', error: { kind: 'permission', message: 'The server refused the message.', detail: '552 5.3.4 Message size exceeds fixed limit' } });
    else if (result === 'uncertain') update({ state: 'uncertain', error: { kind: 'uncertain', message: 'The connection broke before the server confirmed the message.' } });
    else {
      const rejected = result === 'rejected' ? [{ email: m.to.at(-1)!.email, code: 550, message: '5.1.1 No such user here' }] : [];
      Object.assign(m, { boxes: new Set([role(m.account, 'sent')]), date: now() });
      update({ state: 'sent', error: null, rejected });
      if (rejected.length === 0) { m.outbox = null; outbox.delete(oid); respond(m); }
    }
    if (m.outbox && result !== 'waiting') notify('send_failed', thread(m.thread), 'Not sent');
    changed([m.thread]);
  }
  /** In the demo people answer quickly. */
  function respond(m: Msg): void {
    const person = m.to.map((a) => contacts.find((c) => c.email === a.email)).find((c) => c && c.id <= 9);
    if (options.live && person) setTimeout(() => arrive(thread(m.thread), { name: person.name, email: person.email }, 'Got it, thank you. I will get back to you before the end of the day.'), 7000);
  }
  function arrive(t: Thread, from: Address, body: string, to = [address('me', t.account)]): void {
    const m = add(t, { from: 'me', ago: 0, body }, [role(t.account, t.muted ? 'archive' : 'inbox')], now(), true);
    Object.assign(m, { from, to, outgoing: false });
    t.snoozed = null;
    changed([t.id]);
    if (!t.muted) notify('new_mail', t, from.name ?? from.email);
  }

  // ── Reading ──

  function toMessage(m: Msg): Message {
    const s = m.source;
    const forged = s?.warnings?.some((w) => w.type === 'forged_sender');
    const domain = m.from.email.split('@')[1] ?? null;
    const checked = m.outgoing ? null : (s?.checked ?? !forged);
    return {
      id: m.id, thread_id: m.thread, account_id: m.account, from: m.from, also_from: (s?.others ?? []).map(written), sender: null, reply_to: (s?.reply_to ?? []).map(written), to: m.to, cc: m.cc, bcc: m.bcc, date: m.date,
      subject: m.subject, snippet: strip(m.html).slice(0, 180), unread: m.unread, starred: m.starred, answered: false, forwarded: false, outgoing: m.outgoing,
      size: m.html.length + m.attachments.reduce((n, a) => n + a.size, 0), mailbox_ids: [...m.boxes], attachments: m.attachments,
      auth: { spf: checked, dkim: checked, dmarc: checked, signed_by: checked ? domain : null, mailed_by: checked === null ? null : domain }, warnings: s?.warnings ?? [],
      security: proof(m), invite: secret(m) ? null : invite(m), receipt_to: told.has(m.id) ? null : (s?.receipt ?? null), body_ready: !absent.has(m.id), outbox: m.outbox,
      unsubscribe: s?.unsubscribe ? (s.from === 'mapping' ? { one_click: false, url: null, mailto: `mailto:discuss-leave@${domain}?subject=unsubscribe` } : { one_click: true, url: `https://${domain}/unsubscribe`, mailto: null }) : null,
    };
  }
  /** Messages whose text is not on this device. */
  const absent = new Set<number>();
  /** Messages that somebody was told about that they were read. */
  const told = new Set<number>();
  const proof = (m: Msg): Security => ({ ...NONE, ...m.source?.security, signed_at: m.source?.signedBefore ? m.date - m.source.signedBefore * HOUR : null });

  // ── Filters ──

  const missing = (a: Rule['actions'][number]): boolean => 'mailbox_id' in a && !mailboxes.some((m) => m.id === a.mailbox_id);
  /** What the user has to know about it. No filter runs on the server yet. */
  const remarked = (r: Rule): Rule => ({ ...r, on_server: false, server_note: `${r.actions.some(missing) ? 'A folder or label it uses no longer exists. ' : ''}It works while Postrider is running.` });

  const answers = new Map<number, 'accepted' | 'tentative' | 'declined'>();
  function invite(m: Msg): Message['invite'] {
    const i = m.source?.invite;
    if (!i) return null;
    const start = Math.ceil((now() + i.inHours * HOUR) / HOUR) * HOUR;
    const own = answers.get(m.id) ?? null;
    const uid = i.uid ?? `demo-${m.id}`;
    return { ...i, in_calendar: calendar.placeOf(uid), method: i.method ?? 'REQUEST', uid, part: '9', start, end: start + i.hours * HOUR, my_response: own, attendees: i.attendees.map((a) => (a.address.name === ME.name ? { ...a, response: own } : a)) };
  }

  function browse(): { flow: string; auth_url: string } {
    const flow = `demo-${id()}`;
    flows.set(flow, setTimeout(() => { flows.delete(flow); emit({ type: 'oauth', flow, error: null }); }, 3000));
    return { flow, auth_url: 'https://accounts.example/authorize?client_id=demo' };
  }
  const calendar = createCalendar({ emit, accounts: () => accounts, fail, browse });

  reset();
  if (!options.empty) { settings = { ...defaults, language: options.language ?? '' }; seed(null); }
  calendar.fill();
  counts();
  if (options.live && !options.empty) {
    setTimeout(() => {
      const t = [...threads.values()].find((x) => x.subject === 'Saturday?');
      if (t) arrive(t, { name: 'Kofi Mensah', email: people.kofi[1] }, 'Update: Amara has found boots. They are orange. We will not lose her in the fog.');
    }, 25_000);
  }

  function bootstrap(): Bootstrap {
    const open = store === 'open';
    return {
      store, passphrase_set: passphrase !== null, version: '0.1.0', platform: 'web', resource_base: 'demo:', settings, accounts: open ? accounts.map(asKnown) : [], mailboxes: open ? mailboxes : [],
      templates: open ? templates : [], sync: open ? [...status.values()] : [], tabs: open ? tabs() : [], outbox: open ? outboxItems() : [],
    };
  }
  const serversOf = (c: AccountConfig) => [c.incoming, c.outgoing].flatMap((x) => ('server' in x ? [x.server] : [])).concat(c.sieve ?? []);
  /** With what follows from everything else. */
  const asKnown = (a: Account): Account => ({
    ...a, only_here: a.only_here + [...messages.values()].filter((m) => m.account === a.id && (a.caps.drop_box || m.outbox !== null)).length,
    certificate_exceptions: [...a.certificate_exceptions, ...[...trusted.values()].filter((c) => serversOf(a.config).some((x) => x.host === c.host))],
  });
  /** Tries a configuration. Keeps the certificate that was in the way, so that the user can accept it. */
  function verify(config: AccountConfig, password: string | null, smtp_password: string | null): void {
    // One yes is enough for all ports of a server.
    const accepted = { has: (key: string) => [...trusted.values()].some((c) => key.startsWith(`${c.host} `) && key.endsWith(` ${c.sha256}`)) };
    try { signIn(config, password, smtp_password, accepted, bridge); } catch (e) {
      const c = (e as ApiError).certificate;
      if (c) shown.set(exceptionKey(c.host, c.port, c.sha256), c);
      throw e;
    }
  }
  const outboxItems = () => [...outbox.values()].flatMap((p) => messages.get(p.message)?.outbox ?? []);
  function setStatus(account_id: number, change: Partial<SyncStatus>): void {
    const s = { ...status.get(account_id)!, ...change, account_id };
    status = new Map(status).set(account_id, s);
    emit({ type: 'sync', status: s });
  }
  /** Older mail trickles in after an account was added. */
  async function download(account_id: number): Promise<void> {
    setStatus(account_id, { state: 'syncing' });
    await pause(1200);
    const total = 18_400;
    for (let done = 400; done < total && status.has(account_id); done += 1700) {
      setStatus(account_id, { state: 'backfilling', done, total });
      await pause(700);
    }
    if (status.has(account_id)) setStatus(account_id, { state: 'idle', done: null, total: null, last_sync: now() });
  }
  const decide = (sender: string, change: Partial<SenderEntry>) => {
    const entry = { sender, blocked: false, allow_images: false, ...senders.get(sender), ...change };
    if (entry.blocked || entry.allow_images) senders.set(sender, entry);
    else senders.delete(sender);
    contacts = contacts.map((c) => (c.email === sender ? { ...c, blocked: entry.blocked, allow_images: entry.allow_images } : c));
    emit({ type: 'contacts_changed' });
  };

  // ── People ──

  const partsOf = (s: string) => s.toLowerCase().split(/[^\p{L}\p{N}]+/u).filter(Boolean);
  const belongs = (c: Contact, kind: ContactKind) => kind === 'all' || (kind === 'saved' ? c.saved : c.blocked);
  const { compare } = new Intl.Collator();
  let sorted: { from: Contact[]; all: { contact: Contact; words: string[]; of: Record<ContactKind, boolean> }[] } = { from: [], all: [] };
  /** By name, and those without one by address. */
  function inOrder(): typeof sorted.all {
    if (sorted.from !== contacts) {
      const all = contacts.map((contact) => ({ contact, words: partsOf(`${contact.name} ${contact.email}`), of: { all: true, saved: belongs(contact, 'saved'), blocked: belongs(contact, 'blocked') } }));
      sorted = { from: contacts, all: all.sort((a, b) => compare(a.contact.name || a.contact.email, b.contact.name || b.contact.email)) };
    }
    return sorted.all;
  }

  // ── Keys ──

  const good = (k: Key) => k.trust !== 'rejected' && !k.revoked && (k.expires === null || k.expires > now());
  const holders = (k: Key) => accounts.flatMap((a) => a.identities).filter((i) => i.pgp_key === k.fingerprint || i.smime_cert === k.fingerprint);
  const rank = (k: Key) => (holders(k).length ? 0 : k.private ? 1 : k.trust === 'verified' || (k.source === 'imported' && k.issuer_trusted) ? 2 : k.source === 'imported' ? 3 : k.issuer_trusted ? 4 : 5);
  /** The one that mail to this address is encrypted with: one's own, a verified one, one that was imported, one that an authority vouches for, or else the first that came. One of each kind only if as much speaks for both. */
  function keyFor(email: string, scheme: CryptoScheme): Key | undefined {
    const known = keys.filter((k) => good(k) && k.emails.includes(email.toLowerCase())).sort((a, b) => rank(a) - rank(b));
    return known.find((k) => k.scheme === scheme && rank(k) === rank(known[0]!));
  }
  const asUsed = (k: Key): Key => ({ ...k, trust: k.issuer_trusted && k.trust === 'unverified' ? 'verified' : k.trust, in_use: k.emails.some((e) => keyFor(e, k.scheme) === k) });
  /** One provider publishes the keys of its users. */
  async function publish(email: string): Promise<void> {
    await pause(400);
    const found = contacts.find((c) => c.email === email && c.email.endsWith('@weiss-druck.example'));
    if (!found || keys.some((k) => k.emails.includes(email))) return;
    keys = [...keys, { scheme: 'open_pgp', fingerprint: '51E7 0B4C 9D20 8AF3 6C15  7E02 B6D8 4F91 A30C 2E68', user_ids: [`${found.name} <${found.email}>`], emails: [found.email], private: false, created: now() - 90 * 24 * HOUR, expires: null, revoked: false, algorithm: 'Ed25519', trust: 'unverified', source: 'wkd', ...PGP }];
    emit({ type: 'keys_changed' });
  }
  /** Only the owner of a key can say how long it lasts, and that it is not to be used any more. */
  function change(fingerprint: string, how: Partial<Key>): Key {
    const old = keys.find((k) => k.fingerprint === fingerprint) ?? fail('not_found', 'This key no longer exists');
    if (old.scheme === 'smime') fail('invalid', 'A certificate can only be renewed or withdrawn by the authority that issued it');
    if (!old.private) fail('invalid', 'Only the owner of a key can change it');
    const next = { ...old, ...how };
    keys = keys.map((k) => (k === old ? next : k));
    emit({ type: 'keys_changed' });
    return asUsed(next);
  }

  // ── The proxy ──

  let proxyPassword: string | null = null;
  /** The stored one goes on being used for the same proxy. It is never sent to another one. */
  function passwordFor(p: NonNullable<Settings['proxy']>): string | null {
    if (!p.username) return null;
    const same = settings.proxy?.host.toLowerCase() === p.host.toLowerCase() && settings.proxy.port === p.port;
    return p.password ?? (same ? proxyPassword : null) ?? fail('invalid', 'Enter the password for this proxy');
  }

  /** All accounts start again, which the answer about another proxy waits for. */
  async function reconnect(): Promise<void> {
    const through = settings.proxy?.host.replace(/^.*?((?:silent|closed)\.example)$/, '$1');
    for (const a of accounts) if (a.enabled) setStatus(a.id, { state: 'connecting', error: null });
    await pause(900);
    const error: ApiError | null = through === 'silent.example' ? { kind: 'timeout', message: 'Proxy: silent.example did not answer' } : through === 'closed.example' ? { kind: 'network', message: 'The proxy answers, but nothing gets through it' } : null;
    for (const a of accounts) if (a.enabled) setStatus(a.id, error ? { state: 'error', error } : { state: 'idle', error: null, last_sync: now() });
  }

  const handlers: Handlers = {
    'app.bootstrap': bootstrap,
    'app.unlock': ({ passphrase: given }) => {
      if (given !== passphrase) fail('auth', 'Wrong passphrase');
      store = 'open';
      return bootstrap();
    },
    'app.lock': () => {
      if (passphrase === null) fail('invalid', 'Set a passphrase first.');
      store = 'locked';
      emit({ type: 'locked' });
      return {};
    },
    'app.set_passphrase': (r) => {
      if (passphrase !== null && r.current !== passphrase) fail('auth', 'That is not the current passphrase.');
      passphrase = r.new;
      if (store === 'needs_passphrase' && r.new !== null) store = 'open';
      emit({ type: 'settings_changed' });
      return {};
    },
    'app.reset': () => { reset(); passphrase = null; store = 'open'; return bootstrap(); },
    'app.prepare_quit': outboxItems,
    'app.open_url': ({ url, text, confirmed }) => {
      const to = URL.canParse(url) ? new URL(url) : fail('invalid', 'This is not the address of a web page');
      if (!/^https?:$/.test(to.protocol)) fail('invalid', 'This is not the address of a web page');
      const { host, hostname } = to;
      const shown = /^\s*(?:https?:\/\/)?((?:[\w-]+\.)+[a-z]{2,})/i.exec(text ?? '')?.[1];
      const warning = shown && shown.replace(/^www\./, '') !== host.replace(/^www\./, '') ? `The link shows ${shown}, but leads to ${host}.`
        : to.username ? `What stands before the @ in this address is only a user name. The link leads to ${host}.`
        : /(^|\.)xn--/.test(hostname) ? `The name of this site mixes letters of different alphabets, as if it were to be mistaken for another one. The link leads to ${host}.`
        : /^[\d.]+$|^\[/.test(hostname) ? `This address is only a number, while web sites usually have a name. The link leads to ${host}.`
        : null;
      return !warning || confirmed ? { opened: true, host, warning: null } : { opened: false, host, warning };
    },
    'app.diagnostics': () => ({
      version: '0.1.0', uptime_secs: Math.round(performance.now() / 1000), memory_bytes: 48_600_000, database_bytes: 312_000_000, files_bytes: 86_400_000, messages: messages.size, threads: threads.size,
      queued_operations: outboxItems().length, problems: [],
      accounts: accounts.map((a) => {
        const s = status.get(a.id);
        const connected = a.enabled && s?.state !== 'offline' && s?.state !== 'error';
        return {
          account_id: a.id, protocol: a.config.incoming.protocol, connected, push: connected && a.caps.push,
          // The others open a connection when there is something to ask.
          tls: a.enabled && a.config.incoming.protocol === 'imap' ? 'TLSv1.3 TLS13_AES_256_GCM_SHA384' : null, caps: a.caps, last_sync: s?.last_sync ?? null, last_error: s?.error ?? null,
        };
      }),
    }),
    // Like the real one, this never gives a proxy password back.
    'settings.set': async (s) => {
      if (Math.max(s.quiet_from, s.quiet_until) >= 24 * 60) fail('invalid', 'Quiet hours have to begin and end within a day');
      if (s.auto_lock_minutes > 0 && passphrase === null) fail('invalid', 'Set a passphrase first. Without one, nobody could be kept out.');
      const before = JSON.stringify(settings.proxy);
      if (s.proxy) proxyPassword = passwordFor(s.proxy);
      settings = { ...s, proxy: s.proxy && { ...s.proxy, password: null } };
      emit({ type: 'settings_changed' });
      const answer = settings;
      if (JSON.stringify(settings.proxy) !== before) await reconnect();
      return answer;
    },
    'settings.try_proxy': async (p) => {
      passwordFor(p);
      await pause(700);
      if (p.host.endsWith('silent.example')) fail('timeout', 'Proxy: silent.example did not answer');
      if (p.password === 'wrong') fail('auth', 'The proxy did not accept the user name or password');
      if (p.host.endsWith('closed.example')) fail('timeout', 'The proxy answers, but not imap.hearth.example behind it');
      return {};
    },
    'accounts.discover': async ({ email }) => { await busy('setup', 900); return discover(email, settings.oauth_clients); },
    'accounts.find_bridge': async ({ imap_port, smtp_port }) => {
      await pause(250);
      const found = findBridge(bridge, imap_port, smtp_port, trusted);
      const c = found.certificate;
      if (c) shown.set(exceptionKey(c.host, c.port, c.sha256), c);
      return found;
    },
    'accounts.oauth_providers': () => oauthProviders(settings.oauth_clients),
    'accounts.cancel_setup': () => { cancel('setup'); return {}; },
    'accounts.add': async ({ email, name, display_name, color, config, password, smtp_password, oauth_flow }) => {
      await busy('setup', 1100);
      verify(config, password, smtp_password);
      if (config.sign_in.type === 'oauth' && oauth_flow === null) fail('auth', 'Sign in first.');
      if (accounts.some((a) => a.email.toLowerCase() === email.toLowerCase())) fail('conflict', 'This mailbox is in Postrider already');
      const own_smtp_password = smtp_password !== null;
      if (accounts.length === 0) { mailboxes = []; seed({ email, name, display_name, color, config, own_smtp_password }); }
      else {
        const free = color ?? COLORS.find((c) => accounts.every((a) => a.color !== c)) ?? COLORS[0]!;
        accounts = [...accounts, makeAccount(Math.max(...accounts.map((x) => x.id)) + 1, email, name || email, free, config, display_name, own_smtp_password)];
      }
      const added = accounts.find((a) => a.email === email)!;
      counts();
      emit({ type: 'accounts_changed' });
      void download(added.id);
      return added;
    },
    'accounts.update': async (r) => {
      const old = accounts.find((x) => x.id === r.account_id) ?? fail('not_found', 'This account no longer exists.');
      if (r.config || r.password || r.smtp_password || r.oauth_flow) {
        await busy('setup', 700);
        const address = (s: ServerConfig) => JSON.stringify([s.host, s.port, s.tls, s.username]);
        const known = serversOf(old.config).map(address);
        const elsewhere = serversOf(r.config ?? old.config).some((s) => !known.includes(address(s)));
        if (elsewhere && old.config.sign_in.type !== 'oauth' && r.password === null && r.smtp_password === null) fail('auth', 'Enter the password again. A stored one is never sent to a server it was not entered for', { server: 'incoming' });
        // Without a new one, the stored password for sending goes on being used. Nobody here knows it.
        const stays = r.smtp_password === null && old.own_smtp_password;
        verify(r.config ?? old.config, r.password, r.smtp_password?.type === 'own' ? r.smtp_password.password : stays ? '' : null);
      }
      // Something else may have changed meanwhile.
      const a = accounts.find((x) => x.id === r.account_id) ?? fail('not_found', 'This account no longer exists.');
      const next: Account = { ...a, name: r.name ?? a.name, color: r.color ?? a.color, enabled: r.enabled ?? a.enabled, position: r.position ?? a.position, config: r.config ?? a.config, caps: r.config ? capsOf(r.config) : a.caps, own_smtp_password: r.smtp_password ? r.smtp_password.type === 'own' : a.own_smtp_password };
      accounts = accounts.map((x) => (x === a ? next : x)).sort((x, y) => x.position - y.position);
      if (r.config || r.password || r.smtp_password || r.oauth_flow) setStatus(a.id, { state: 'idle', error: null, last_sync: now() });
      emit({ type: 'accounts_changed' });
      return asKnown(next);
    },
    'accounts.reorder': ({ account_ids }) => {
      // One that is not mentioned follows behind the others: it can have been added while the user was moving them.
      const order = [...new Set([...account_ids, ...accounts.map((a) => a.id)])];
      accounts = order.flatMap((aid) => accounts.find((a) => a.id === aid) ?? []).map((a, position) => ({ ...a, position }));
      emit({ type: 'accounts_changed' });
      return {};
    },
    'accounts.remove': ({ account_id }) => {
      accounts = accounts.filter((a) => a.id !== account_id);
      for (const [k, p] of outbox) if (messages.get(p.message)?.account === account_id) { clearTimeout(p.timer); outbox.delete(k); }
      for (const m of [...messages.values()]) if (m.account === account_id) messages.delete(m.id);
      for (const d of [...drafts.values()]) if (d.account_id === account_id) drafts.delete(d.id);
      mailboxes = mailboxes.filter((b) => b.account_id !== account_id);
      status.delete(account_id);
      emit({ type: 'accounts_changed' });
      return {};
    },
    'accounts.oauth_start': ({ config }) => {
      const provider = config.sign_in.type === 'oauth' ? config.sign_in.provider : fail('invalid', 'This account signs in with a password.');
      const client = provider.type === 'custom' ? settings.oauth_clients.find((c) => c.provider.type === 'custom' && c.provider.issuer === provider.issuer) : oauthProviders(settings.oauth_clients).find((p) => p.provider.type === provider.type)?.available;
      if (!client) fail('invalid', 'This provider wants a client ID, and there is none in the settings');
      return browse();
    },
    'accounts.oauth_cancel': ({ flow }) => { clearTimeout(flows.get(flow)); flows.delete(flow); return {}; },
    'accounts.trust_certificate': ({ host, port, sha256, trusted: yes }) => {
      const key = exceptionKey(host, port, sha256);
      const c = shown.get(key);
      if (yes && !c?.can_trust) fail('permission', 'This certificate cannot be accepted.');
      if (yes) trusted.set(key, c!);
      else { trusted.delete(key); accounts = accounts.map((a) => ({ ...a, certificate_exceptions: a.certificate_exceptions.filter((x) => exceptionKey(x.host, x.port, x.sha256) !== key) })); }
      emit({ type: 'accounts_changed' });
      return {};
    },
    'accounts.sync_now': ({ account_id }) => {
      const which = accounts.filter((a) => account_id === null || a.id === account_id);
      for (const a of which) setStatus(a.id, { state: 'syncing', error: null });
      void pause(600).then(() => { for (const a of which) if (status.has(a.id)) setStatus(a.id, { state: 'idle', last_sync: now() }); });
      return {};
    },
    'accounts.quota': ({ account_id }) => (accounts.find((a) => a.id === account_id)?.caps.quota ? (account_id === 2 ? { used: 47_300_000_000, limit: 50_000_000_000 } : { used: 3_400_000_000, limit: 15_000_000_000 }) : null),
    'accounts.vacation': ({ account_id }) => (accounts.some((a) => a.id === account_id && !a.enabled) ? fail('network', 'This account is switched off') : null) ?? vacation.get(account_id) ?? { enabled: false, from: null, until: null, subject: '', message: '', contacts_only: false },
    'accounts.set_vacation': ({ account_id, vacation: v }) => { vacation.set(account_id, v); return {}; },
    'identities.save': (i) => {
      if ([i.pgp_key, i.smime_cert].some((f) => f !== null && !keys.some((k) => k.private && k.fingerprint === f))) fail('invalid', 'The key for signing is not on this device. Choose another one, or none.');
      const saved = { ...i, id: i.id || id() };
      accounts = accounts.map((a) => {
        if (a.id !== i.account_id) return a;
        const others = a.identities.filter((x) => x.id !== saved.id).map((x) => (saved.is_default ? { ...x, is_default: false } : x));
        return { ...a, identities: [...others, saved].sort((x, y) => x.id - y.id) };
      });
      emit({ type: 'accounts_changed' });
      return saved;
    },
    'identities.delete': ({ identity_id }) => {
      if (accounts.some((a) => a.identities.length === 1 && a.identities[0]!.id === identity_id)) fail('invalid', 'An account needs at least one address to send from.');
      accounts = accounts.map((a) => {
        const rest = a.identities.filter((x) => x.id !== identity_id);
        return { ...a, identities: rest.some((x) => x.is_default) ? rest : rest.map((x, n) => ({ ...x, is_default: n === 0 })) };
      });
      emit({ type: 'accounts_changed' });
      return {};
    },
    'mailboxes.list': () => mailboxes,
    'mailboxes.create': (r) => {
      flat(r.account_id, r.kind, r.parent_id);
      if (mailboxes.some((b) => b.account_id === r.account_id && b.parent_id === r.parent_id && b.name.toLowerCase() === r.name.toLowerCase())) fail('invalid', `“${r.name}” exists already.`);
      const b = { ...box(id(), r.account_id, r.name, null, r.color ?? '#5f6d66'), kind: r.kind, parent_id: r.parent_id };
      mailboxes = [...mailboxes, b];
      emit({ type: 'mailboxes_changed' });
      return b;
    },
    'mailboxes.update': (r) => {
      const b = mailboxes.find((x) => x.id === r.mailbox_id) ?? fail('not_found', 'This folder no longer exists.');
      flat(b.account_id, b.kind, r.parent_id);
      const next: Mailbox = {
        ...b, name: r.name ?? b.name, color: r.color === '' ? null : (r.color ?? b.color), hidden: r.hidden ?? b.hidden, synced: r.synced ?? b.synced, role: r.role ?? b.role,
        parent_id: r.parent_id === null ? b.parent_id : r.parent_id || null,
      };
      mailboxes = mailboxes.map((x) => (x === b ? next : r.role && x.account_id === b.account_id && x.role === r.role ? { ...x, role: null, can_rename: true, can_delete: true } : x));
      emit({ type: 'mailboxes_changed' });
      return next;
    },
    'mailboxes.delete': ({ mailbox_id }) => {
      const doomed = new Set([mailbox_id]);
      // Children can be listed before their parents.
      for (let before = 0; before < doomed.size; ) { before = doomed.size; for (const b of mailboxes) if (b.parent_id !== null && doomed.has(b.parent_id)) doomed.add(b.id); }
      for (const m of messages.values()) {
        const before = m.boxes.size;
        for (const b of doomed) m.boxes.delete(b);
        if (before > 0 && m.boxes.size === 0) place(m, 'trash');
      }
      mailboxes = mailboxes.filter((b) => !doomed.has(b.id));
      emit({ type: 'mailboxes_changed' });
      changed([]);
      return {};
    },
    'mailboxes.empty': ({ mailbox_id }) => {
      for (const m of [...messages.values()]) if (m.boxes.has(mailbox_id)) messages.delete(m.id);
      changed([]);
      return {};
    },
    'mailboxes.export': async ({ account_id, mailbox_id, path }) => {
      if (running.get('export')!.size) fail('conflict', 'Mail is being exported already');
      const which = mailboxes.filter((b) => b.account_id === account_id && (mailbox_id === null || b.id === mailbox_id) && b.selectable);
      const total = Math.max(1, which.reduce((n, b) => n + b.total, 0));
      for (let done = 0; done <= total; done += Math.ceil(total / 8)) {
        emit({ type: 'export_progress', done, total, waits: null });
        await busy('export', 90);
      }
      return { paths: which.map((b) => `${path}/${b.name}.mbox`) };
    },
    'mailboxes.cancel_export': () => { cancel('export'); return {}; },
    'mailboxes.import': async ({ mailbox_id, paths }) => {
      if (running.get('import')!.size) fail('conflict', 'Another import is still running. Wait until it has finished.');
      const into = mailboxes.find((b) => b.id === mailbox_id) ?? fail('not_found', 'This folder no longer exists.');
      // One message in an .eml file, a few in anything else that could be a mailbox.
      const mail = paths.flatMap((path) => (/\.(pdf|png|txt|zip)$/i.test(path) ? [] : Array.from({ length: /\.eml$/i.test(path) ? 1 : 12 }, (_, i) => `${path.split('/').at(-1)} ${i + 1}`)));
      if (mail.length === 0) fail('invalid', 'There is no mail in this file. Postrider reads mbox files and single messages (.eml).');
      let imported = 0;
      const here = () => new Set([...messages.values()].filter((m) => m.boxes.has(into.id)).map((m) => m.subject));
      const there = here();
      for (const [i, subject] of mail.entries()) {
        emit({ type: 'import_progress', done: i, total: mail.length, waits: null });
        await busy('import', 60).catch((e: ApiError) => { throw { ...e, message: `The import was stopped. ${imported ? `${imported} messages have been imported. Import the same files again to get the rest.` : ''}`.trim() }; });
        if (there.has(subject)) continue;
        const t = newThread(into.account_id, subject);
        add(t, { from: 'dana', ago: 0, body: 'From an old computer.' }, [into.id], now() - (i + 400) * 86_400, false);
        changed([t.id]);
        imported++;
      }
      emit({ type: 'import_progress', done: mail.length, total: mail.length, waits: null });
      return { imported, present: mail.length - imported, refused: 0, reason: null };
    },
    'mailboxes.cancel_import': () => { cancel('import'); return {}; },
    'threads.list': ({ view, offset, limit, preview }) => {
      const unclear = view.type === 'search' && view.query.search(UNCLEAR) >= 0;
      if (view.type === 'search' && view.query.trim() && !preview && !unclear) recent = [view.query, ...recent.filter((q) => q !== view.query)].slice(0, 20);
      const hits = select(view);
      // The real one gives no more than that at once.
      const end = offset + Math.min(limit, 500);
      const items = hits.slice(offset, end).map((h) => row(h.t, view, h.m));
      for (let i = Math.max(offset, hits.length); i < Math.min(end, hits.length + crowd); i++) items.push({ ...row(hits[0]!.t, view, hits[0]!.m), id: 1e9 + i, subject: `Row ${i}`, unread_count: 0 });
      return {
        total: hits.length + crowd, unread: hits.filter((h) => fresh(h.t)).length, items, coverage, up_to: Math.max(0, ...messages.keys()),
        query_error: unclear ? 'Unknown date. Write it like after:2026/12/24.' : null,
      };
    },
    'threads.get': ({ thread_id }): ThreadDetail => {
      const t = thread(thread_id);
      const all = inThread(t.id);
      const own = draftsIn(t.id);
      if (all.length === 0 && own.length === 0) fail('not_found', 'This conversation no longer exists.');
      return {
        id: t.id, account_id: t.account, subject: all.length ? t.subject : own[0]!.subject, label_ids: labelIds(all, null), mailbox_ids: [...new Set(all.flatMap((m) => [...m.boxes]))], starred: all.some((m) => m.starred),
        important: t.important, muted: t.muted, snoozed_until: t.snoozed, category: t.category, messages: all.map(toMessage), drafts: own,
      };
    },
    'messages.body': ({ message_id, load_images }) => {
      const m = readable(message_id);
      if (absent.has(m.id)) fail('network', 'The server cannot be reached.');
      const loaded = load_images || !!senders.get(m.from.email)?.allow_images;
      // Only this file's own content comes through here, so a pattern is enough to find the links.
      const links: BodyLink[] = [];
      const html = m.html.replace(/<a\b([^>]*?)href="([^"]*)"([^>]*)>([\s\S]*?)<\/a>/g, (_, a: string, url: string, b: string, inner: string) => {
        links.push({ url: url.replaceAll('&amp;', '&'), text: strip(inner) });
        return `<a${a}href="pr-link:${message_id}/${links.length - 1}" title="${url}"${b}>${inner}</a>`;
      });
      return { message_id, subject: m.source?.inner ?? null, html, links, plain: m.plain, blocked_images: loaded ? 0 : (m.source?.images ?? 0), blocked_trackers: m.source?.trackers ?? 0, images_loaded: loaded, truncated: false, security: proof(m), attachments: m.attachments, invite: invite(m) };
    },
    'messages.source': ({ message_id }) => {
      const m = message(message_id);
      const who = (a: Address) => `${a.name ?? ''} <${a.email}>`;
      return { truncated: false, source: `From: ${who(m.from)}\nTo: ${m.to.map(who).join(', ')}\nSubject: ${m.subject}\nDate: ${new Date(m.date * 1000).toUTCString()}\nMessage-ID: <demo.${m.id}@${m.from.email.split('@')[1]}>\nMIME-Version: 1.0\nContent-Type: text/html; charset=utf-8\n\n${m.html}` };
    },
    'messages.export': () => ({ paths: ['Downloads/message.eml'] }),
    'messages.unsubscribe': () => ({ done: true, open_url: null }),
    ...calendar.handlers,
    'messages.respond_invite': ({ message_id, response, calendar_id }) => {
      const m = message(message_id);
      if (secret(m)) fail('unsupported', 'This invitation is encrypted, and Postrider cannot encrypt the answer yet. Please write to the organizer yourself.');
      answers.set(message_id, response);
      const i = invite(m);
      if (i?.uid) calendar.answered({ ...i, uid: i.uid, end: i.end ?? i.start }, response, calendar_id);
      changed([m.thread]);
      return { in_calendar: i ? calendar.placeOf(i.uid) : null };
    },
    'messages.send_receipt': ({ message_id }) => { told.add(message_id); changed([message(message_id).thread]); return {}; },
    'attachments.open': ({ message_id, part, confirmed }) => {
      const m = readable(message_id);
      const a = m.attachments.find((x) => x.part === part);
      if (a?.dangerous && !confirmed) return { opened: false, warning: `“${a.name}” is a program. Programs from mail are a common way to attack computers.`, message: null };
      const inside = a && m.source?.enclosed?.[a.name];
      if (inside) {
        const known = [...enclosed.values()].find((e) => e.source === inside);
        const e = known ?? make({ id: 0, account: m.account, subject: inside.subject }, inside, [], now() - inside.ago * HOUR, false);
        enclosed.set(e.id, e);
        return { opened: false, warning: null, message: { id: e.id, from: [e.from], to: e.to, cc: e.cc, subject: e.subject, date: e.date } };
      }
      return fail('unsupported', 'The demo has no real files to open.');
    },
    'attachments.save': () => fail('unsupported', 'The demo has no real files to save.'),
    'senders.trust': ({ sender, allow_images }) => { decide(sender, { allow_images }); return {}; },
    'senders.block': ({ sender, blocked }) => { decide(sender, { blocked }); return {}; },
    'senders.list': () => [...senders.values()],
    'actions.apply': ({ target, action }) => {
      if (action.type !== 'delete_forever') return apply(resolve(target), action);
      const deletable = (r: MailboxRole | null | undefined) => r === 'trash' || r === 'junk';
      const v = target.type === 'messages' ? null : target.view;
      const binned = v?.type === 'search' ? /(?:^|\s)in:(?:trash|bin|spam|junk)(?:\s|$)/i.test(v.query) : deletable(v?.type === 'role' ? v.role : v?.type === 'mailbox' ? mailboxes.find((b) => b.id === v.mailbox_id)?.role : null);
      if (target.type !== 'messages' && !binned) fail('invalid', 'Only what is in Trash or Spam can be deleted forever');
      return apply(resolve(target).filter((m) => mailboxes.some((b) => m.boxes.has(b.id) && deletable(b.role))), action);
    },
    'actions.undo': ({ action_id }) => { (undo.get(action_id) ?? (() => fail('not_found', 'This can no longer be undone.')))(); undo.delete(action_id); return {}; },
    'search.suggest': ({ text, limit }) => {
      const q = text.trim().toLowerCase();
      if (!q) return recent.slice(0, limit).map((query) => ({ type: 'recent' as const, query }));
      const word = q.split(/\s+/).at(-1)!;
      const ops: [string, string][] = [['has:attachment', 'With attachments'], ['is:unread', 'Not read yet'], ['is:starred', 'With a star'], ['in:anywhere', 'Including spam and trash'], ['older_than:1y', 'Older than a year'], ['larger:5m', 'Larger than 5 MB']];
      return [
        ...recent.filter((r) => r.toLowerCase().startsWith(q)).slice(0, 2).map((query) => ({ type: 'recent' as const, query })),
        ...ops.filter(([o]) => word.length > 1 && o.startsWith(word)).map(([t, description]) => ({ type: 'operator' as const, text: t, description })),
        // With all that was typed, or with the last word alone.
        ...contacts.filter((c) => [q, word].some((w) => `${c.name} ${c.email}`.toLowerCase().includes(w))).slice(0, 3).map((c) => ({ type: 'contact' as const, address: { name: c.name, email: c.email } })),
        ...mailboxes.filter((b) => !b.role && [q, word.replace(/^(?:label|in):/, '')].some((w) => w && b.name.toLowerCase().startsWith(w))).map((b) => ({ type: 'label' as const, mailbox_id: b.id, name: b.name })),
        ...select({ type: 'search', query: text, account_id: null }).slice(0, 4).map(({ t, date }) => ({ type: 'thread' as const, thread_id: t.id, subject: t.subject, from: inThread(t.id)[0]!.from.name ?? '', date })),
      ].slice(0, limit);
    },
    'search.forget': ({ query }) => { recent = query === null ? [] : recent.filter((r) => r.toLowerCase() !== query.toLowerCase()); return {}; },
    'compose.start': ({ from }) => {
      if (from.type === 'blank') return blank(from.account_id);
      if (from.type === 'template') {
        const t = templates.find((x) => x.id === from.template_id) ?? fail('not_found', 'This template no longer exists.');
        const d = blank(null);
        return { ...d, subject: t.subject, html: after(t.html, d.html) };
      }
      if (from.type === 'mailto') {
        const u = new URL(from.url);
        // A plus is a plus here, not a space as in the addresses of web pages.
        const given = new URLSearchParams(u.search.replaceAll('+', '%2B'));
        const d = blank(null);
        const list = (s: string | null) => (s ?? '').split(',').map((x) => x.trim()).filter(Boolean).map((email) => ({ name: null, email }));
        const text = given.get('body');
        return { ...d, to: [...list(decodeURIComponent(u.pathname)), ...list(given.get('to'))], cc: list(given.get('cc')), bcc: list(given.get('bcc')), subject: given.get('subject') ?? '', html: text ? after(paragraphs(text), d.html) : d.html };
      }
      const m = message(from.message_id);
      if (from.type === 'reply') return answer(m, from.all);
      const d = blank(m.account);
      if (from.type === 'continue') {
        const attached = m.attachments.map(copied);
        files.set(d.id, attached);
        adopted.set(d.id, m);
        return { ...d, thread_id: m.thread, to: m.to, cc: m.cc, bcc: m.bcc, subject: m.subject, html: m.html, attachments: attached, encrypt: secret(m), on_server: true };
      }
      if (from.type === 'forward') {
        const attached = from.as_attachment ? [{ id: `${id()}`, name: `${m.subject || 'message'}.eml`, mime: 'message/rfc822', size: m.html.length + 900, content_id: null, preview_url: null, was_encrypted: secret(m) }] : m.attachments.map(copied);
        files.set(d.id, attached);
        return { ...d, kind: 'forward', related: m.id, subject: prefixed('Fwd:', m.source?.inner ?? m.subject), quote_html: from.as_attachment ? null : quoteOf(m), quote_encrypted: secret(m) && !from.as_attachment, encrypt: secret(m), attachments: attached };
      }
      const attached = m.attachments.map(copied);
      files.set(d.id, attached);
      return { ...d, to: m.to, cc: m.cc, bcc: m.bcc, subject: m.subject, html: m.html, attachments: attached };
    },
    'drafts.get': ({ draft_id }) => drafts.get(draft_id) ?? fail('not_found', 'This draft no longer exists.'),
    'drafts.save': ({ draft, force }) => {
      const stored = drafts.get(draft.id);
      if (!force) guardRevision(draft);
      else if (stored && stored.rev !== draft.rev) { const copy = { ...stored, id: id() }; files.set(copy.id, stored.attachments); drafts.set(copy.id, copy); }
      const saved = keep({ ...draft, rev: Math.max(draft.rev, stored?.rev ?? 0), thread_id: draft.thread_id ?? stored?.thread_id ?? null });
      changed([saved.thread_id!]);
      return { draft_id: saved.id, rev: saved.rev, thread_id: saved.thread_id!, saved_at: saved.updated_at, on_server: saved.on_server };
    },
    'drafts.discard': ({ draft_id }) => {
      const d = drafts.get(draft_id);
      const f = files.get(draft_id);
      drafts.delete(draft_id);
      files.delete(draft_id);
      const back = replace(draft_id);
      if (!d) return { undo: null, count: 0, error: null };
      emit({ type: 'draft_changed', draft_id, gone: true });
      changed([d.thread_id!]);
      return { undo: undoable(() => { back(); drafts.set(d.id, d); if (f) files.set(d.id, f); changed([d.thread_id!]); }), count: 1, error: null };
    },
    'drafts.attach': async ({ draft_id, source, inline }) => {
      const cid = inline ? `img${id()}@postrider` : null;
      const a: DraftAttachment = source.type === 'bytes'
        ? { id: `${id()}`, name: source.name, mime: source.mime, size: Math.floor(source.base64.length * 0.75), content_id: cid, was_encrypted: false, preview_url: /^image\/(png|jpeg|gif|webp|avif|bmp)$/.test(source.mime) ? `data:${source.mime};base64,${source.base64}` : null }
        : source.type === 'part' ? { ...copied(message(source.message_id).attachments.find((x) => x.part === source.part) ?? fail('not_found', 'This file no longer exists.')), content_id: cid }
          : { id: `${id()}`, name: source.path.split(/[\\/]/).pop()!, ...(/\.png$/i.test(source.path) ? { mime: 'image/png', preview_url: PICTURE } : { mime: 'application/octet-stream', preview_url: null }), size: 48_000, content_id: cid, was_encrypted: false };
      await pause(Math.min(1500, a.size / 4000));
      if (a.size + (files.get(draft_id) ?? []).reduce((n, x) => n + x.size, 0) > 25_000_000) fail('quota', 'The server accepts messages up to 25 MB.');
      files.set(draft_id, [...(files.get(draft_id) ?? []), a]);
      return a;
    },
    'drafts.detach': ({ draft_id, attachment_id }) => { files.set(draft_id, (files.get(draft_id) ?? []).filter((a) => a.id !== attachment_id)); return {}; },
    'compose.send': ({ draft: given, send_at, archive, reveal_files }) => {
      const everyone = [...given.to, ...given.cc, ...given.bcc];
      if (everyone.length === 0) fail('invalid', 'Add at least one recipient.');
      const bad = everyone.find((a) => !/^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(a.email));
      if (bad) fail('invalid', `“${bad.email}” is not an e-mail address.`);
      if (send_at !== null && send_at <= now()) fail('invalid', 'The time for sending has passed.');
      // What is sent is stored first, and stays that way if there turns out to be a reason not to send it.
      guardRevision(given);
      const stored = drafts.get(given.id);
      const draft = stored && words(stored) === words(given) ? given : keep(given);
      if (draft.quote_encrypted && draft.quote_html !== null && !draft.encrypt) fail('crypto', 'The original was encrypted. Remove the quote or encrypt this message.');
      // OpenPGP hides the subject as well. With S/MIME, everybody could always read it, and can now.
      const original = draft.related === null ? undefined : messages.get(draft.related);
      const hidden = original?.source?.security?.encrypted && original.source.security.scheme === 'open_pgp' ? original.subject.replace(/^((re|fwd):\s*)+/i, '').toLowerCase() : '';
      if (hidden && !(draft.encrypt && draft.scheme === 'open_pgp') && draft.subject.toLowerCase().includes(hidden)) fail('crypto', 'The subject was encrypted. Change the subject or encrypt this message.');
      if (!draft.encrypt && !reveal_files && files.get(draft.id)?.some((a) => a.was_encrypted)) fail('crypto', 'A file in this message was encrypted. Remove it or encrypt this message.');
      const missing = draft.encrypt ? everyone.filter((a) => !keyFor(a.email, draft.scheme)) : [];
      if (missing.length) fail('crypto', `There is no key for ${missing.map((a) => a.email).join(', ')}.`);
      const item = submit(draft, send_at ?? now() + settings.undo_send_secs, archive, send_at !== null);
      emit({ type: 'outbox', item });
      changed([item.thread_id]);
      return { outbox_id: item.id, thread_id: item.thread_id, undo_until: item.send_at };
    },
    'compose.check_recipients': ({ emails, lookup }) => {
      if (lookup && settings.key_lookup) for (const email of new Set(emails.map((e) => e.toLowerCase()))) if (!keyFor(email, 'open_pgp') && !keyFor(email, 'smime')) void publish(email);
      return emails.map((email) => {
        const [pgp, smime] = [keyFor(email.toLowerCase(), 'open_pgp'), keyFor(email.toLowerCase(), 'smime')];
        const known = keys.filter((k) => k.emails.includes(email.toLowerCase()) && k.trust !== 'rejected');
        const note = pgp || smime ? (known.some((k) => k !== pgp && k !== smime && good(k) && k.scheme === (pgp ?? smime)!.scheme) ? 'Another key has turned up for this address. Ask the recipient which one is right.' : null)
          : known.some((k) => k.revoked) ? 'The key was revoked by its owner.' : known.length ? 'The key has expired.' : null;
        return { email, pgp: !!pgp, smime: !!smime, verified: (pgp ?? smime)?.trust === 'verified', note };
      });
    },
    'outbox.list': outboxItems,
    'outbox.cancel': ({ outbox_id }) => {
      const p = outbox.get(outbox_id);
      const item = p && messages.get(p.message)?.outbox;
      if (!p || !item) return fail('conflict', 'This message was sent or taken back already');
      if (item.state === 'sending' || item.state === 'uncertain' || item.state === 'sent') return fail('conflict', 'It is too late to take this message back');
      clearTimeout(p.timer);
      outbox.delete(outbox_id);
      messages.delete(p.message);
      p.restore();
      const d = keep({ ...p.draft, thread_id: item.thread_id });
      emit({ type: 'outbox', item: { ...item, state: 'cancelled' } });
      changed([item.thread_id]);
      return d;
    },
    'outbox.send_now': ({ outbox_id }) => {
      const m = messages.get(outbox.get(outbox_id)?.message ?? 0);
      if (m?.outbox) m.outbox = { ...m.outbox, state: 'sending', rejected: [] };
      deliver(outbox_id);
      return {};
    },
    'outbox.settle': ({ outbox_id }) => {
      const m = messages.get(outbox.get(outbox_id)?.message ?? 0);
      outbox.delete(outbox_id);
      if (m?.outbox) {
        emit({ type: 'outbox', item: { ...m.outbox, state: 'sent', rejected: [] } });
        Object.assign(m, { outbox: null, boxes: new Set([role(m.account, 'sent')]) });
        changed([m.thread]);
      }
      return {};
    },
    'templates.save': (t) => { const s = { ...t, id: t.id || id() }; templates = [...templates.filter((x) => x.id !== s.id), s].sort((a, b) => a.name.localeCompare(b.name)); emit({ type: 'settings_changed' }); return s; },
    'templates.delete': ({ template_id }) => { templates = templates.filter((t) => t.id !== template_id); emit({ type: 'settings_changed' }); return {}; },
    'contacts.suggest': ({ text, limit }) => { const q = text.toLowerCase(); return contacts.filter((c) => !/^(updates|notifications|statements|letters|hello|billing|news|track|tickets|loans)@/.test(c.email) && `${c.name} ${c.email}`.toLowerCase().split(/[\s@.]/).some((w) => w.startsWith(q))).slice(0, limit); },
    'contacts.list': ({ text, kind, offset, limit }) => {
      const found = inOrder().filter((c) => c.of[kind] && partsOf(text).every((w) => c.words.some((x) => x.startsWith(w))));
      return { items: found.slice(offset, offset + limit).map((c) => c.contact), total: found.length };
    },
    'contacts.save': (c) => {
      const email = c.email.trim().toLowerCase();
      if (!/^[^\s@]+@[^\s@]+$/.test(email)) fail('invalid', 'This is not an address');
      const old = c.id ? (contacts.find((x) => x.id === c.id) ?? fail('not_found', 'This contact no longer exists.')) : null;
      const other = contacts.find((x) => x.email === email && x !== old);
      if (other?.saved) fail('conflict', 'There is a contact with this address already');
      // Whoever was only collected becomes part of it, with everything known about them.
      const saved: Contact = {
        ...c, email, id: old?.id ?? other?.id ?? id(), saved: true, frequency: (old?.frequency ?? 0) + (other?.frequency ?? 0), last_contact: Math.max(old?.last_contact ?? 0, other?.last_contact ?? 0) || null,
      };
      contacts = [...contacts.filter((x) => x !== old && x !== other), saved];
      decide(email, { blocked: c.blocked, allow_images: c.allow_images });
      return saved;
    },
    'contacts.export': async ({ kind }) => {
      await pause(200);
      if (!contacts.some((c) => belongs(c, kind))) fail('not_found', 'There is nobody to export');
      return {};
    },
    'contacts.delete': ({ contact_id }) => { contacts = contacts.filter((c) => c.id !== contact_id); emit({ type: 'contacts_changed' }); return {}; },
    'contacts.import': () => {
      const found = [['Noor Haddad', 'noor@haddad.example'], ['Emil Sørensen', 'emil@sorensen.example'], ['Tobias Lindgren', people.tobias[1]]].filter(([, email]) => !contacts.some((c) => c.email === email));
      contacts = [...contacts, ...found.map(([name, email]) => ({ id: id(), name: name!, email: email!, frequency: 0, last_contact: null, saved: true, allow_images: false, blocked: false, category: null }))];
      emit({ type: 'contacts_changed' });
      return { imported: found.length, skipped: 3 - found.length };
    },
    'rules.list': () => rules.map(remarked),
    'rules.save': (r) => {
      const stored = rules.find((x) => x.id === r.id);
      const same = (a: Rule) => JSON.stringify([a.name, a.account_id, a.query, a.actions, a.stop]);
      // One that can no longer work can at least be switched off.
      if (!(stored && !r.enabled && same(stored) === same(r))) {
        if (!r.query.trim()) fail('invalid', 'This filter has no conditions. If it is for all mail, write in:anywhere.');
        if (!r.actions.length) fail('invalid', 'Choose what the filter should do');
        for (const a of r.actions) {
          if (missing(a)) fail('not_found', 'The folder or label of this filter no longer exists. Choose another one.');
          if (a.type === 'forward' && !/^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(a.to)) fail('invalid', 'Enter one complete address to forward to, such as name@example.com');
          if (a.type === 'forward' && accounts.some((x) => x.email === a.to && (r.account_id ?? x.id) === x.id)) fail('invalid', 'Mail cannot be forwarded to the account in which it arrives');
        }
      }
      const query = r.query.trim();
      const s: Rule = { ...r, id: r.id || id(), query, name: r.name.trim() || query, on_server: false, server_note: null };
      rules = [...rules.filter((x) => x.id !== s.id), s].sort((a, b) => a.position - b.position);
      return remarked(s);
    },
    'rules.delete': ({ rule_id }) => { rules = rules.filter((r) => r.id !== rule_id); return {}; },
    'rules.reorder': ({ rule_ids }) => { rules = rule_ids.map((r, position) => ({ ...rules.find((x) => x.id === r)!, position })); return {}; },
    'rules.run': ({ rule_id }) => {
      const rule = rules.find((r) => r.id === rule_id) ?? fail('not_found', 'This filter no longer exists');
      if (!suitsOlderMail(rule.actions)) fail('invalid', 'What this filter does only makes sense for new mail');
      const ids = new Set(select({ type: 'search', query: rule.query, account_id: rule.account_id }).map((h) => h.t.id));
      const affected = [...messages.values()].filter((m) => ids.has(m.thread) && m.outbox === null);
      const tokens = rule.actions.map((a): number | null => {
        switch (a.type) {
          case 'forward': case 'quiet': case 'never_junk': return null;
          case 'set_category': return apply(affected, { ...a, always: false }).undo;
          default: return apply(affected, a).undo;
        }
      });
      return { undo: undoable(() => { for (const t of tokens.reverse()) if (t !== null) { undo.get(t)?.(); undo.delete(t); } }), count: ids.size, error: null };
    },
    'keys.list': () => keys.map(asUsed),
    'keys.generate': ({ identity_id, expires_days }) => {
      const i = accounts.flatMap((a) => a.identities).find((x) => x.id === identity_id)!;
      const hex = Array.from(crypto.getRandomValues(new Uint8Array(20)), (b) => b.toString(16).padStart(2, '0')).join('').toUpperCase();
      const k: Key = { scheme: 'open_pgp', fingerprint: hex.match(/.{4}/g)!.join(' '), user_ids: [`${i.name} <${i.email}>`], emails: [i.email], private: true, created: now(), expires: expires_days === null ? null : now() + expires_days * 24 * HOUR, revoked: false, algorithm: 'Ed25519', trust: 'verified', source: 'own', ...PGP };
      keys = [...keys, k];
      accounts = accounts.map((a) => ({ ...a, identities: a.identities.map((x) => (x.id === identity_id ? { ...x, pgp_key: k.fingerprint } : x)) }));
      emit({ type: 'keys_changed' });
      emit({ type: 'accounts_changed' });
      return asUsed(k);
    },
    'keys.import': ({ text, path, password }) => {
      if (path === null && !text?.includes('-----BEGIN')) fail('invalid', 'This is neither an OpenPGP key nor a certificate.');
      const own = path === null ? text!.includes('PRIVATE KEY') : /\.(p12|pfx)$/i.test(path);
      if (own && password === null) fail('auth', 'This key is protected by a password.');
      if (own && password !== 'demo') fail('auth', 'The password of the file is wrong.');
      const k: Key = { ...keys[1]!, fingerprint: '9A10 4C7E 33D2 58FB 0E61  7A8D 21C4 96E0 B53F 1D7A', user_ids: ['Priya Raman <priya.raman@tidewater.example>'], emails: ['priya.raman@tidewater.example'], private: own, trust: 'unverified', source: 'imported', expires: null };
      keys = [...keys.filter((x) => x.fingerprint !== k.fingerprint), k];
      emit({ type: 'keys_changed' });
      // A file from another program often has old ones in it, too.
      return { keys: [asUsed(k)], skipped: path !== null && /old/i.test(path) ? 2 : 0 };
    },
    'keys.export': ({ fingerprint, private: secret, password, path }) => {
      if (secret && (!password || path === null)) fail('invalid', 'A private key needs a passphrase and a file.');
      return { data: secret ? null : `${PGP_HEAD}\n\n(demo key ${fingerprint})\n-----END PGP PUBLIC KEY BLOCK-----\n` };
    },
    'keys.set_trust': ({ fingerprint, trust }) => {
      if (keys.some((k) => k.fingerprint === fingerprint && holders(k).length)) fail('invalid', 'This is your own key. If it should not be used any more, revoke or delete it.');
      keys = keys.map((k) => (k.fingerprint === fingerprint ? { ...k, trust } : k));
      emit({ type: 'keys_changed' });
      return {};
    },
    'keys.set_expiry': ({ fingerprint, expires }) => {
      if (expires !== null && expires <= now()) fail('invalid', 'This day has passed');
      return change(fingerprint, { expires });
    },
    'keys.revoke': ({ fingerprint }) => {
      const k = change(fingerprint, { revoked: true });
      // Nothing is signed with it any more.
      accounts = accounts.map((a) => ({ ...a, identities: a.identities.map((i) => (i.pgp_key === fingerprint ? { ...i, pgp_key: null } : i)) }));
      emit({ type: 'accounts_changed' });
      return { ...k, in_use: false };
    },
    'keys.delete': ({ fingerprint }) => { keys = keys.filter((k) => k.fingerprint !== fingerprint); emit({ type: 'keys_changed' }); return {}; },
    'keys.lookup': async ({ email }) => {
      await publish(email.toLowerCase());
      return keys.filter((k) => k.emails.includes(email.toLowerCase())).map(asUsed);
    },
  };

  const named = (subject: string) => [...threads.values()].find((t) => t.subject === subject);
  const puppets: Puppets = {
    calendar,
    delivery: (...results) => void deliveries.push(...results),
    draftElsewhere(draft_id, change) {
      const d = drafts.get(draft_id);
      if (!d) return;
      if (change === null) drafts.delete(draft_id);
      else drafts.set(draft_id, { ...d, ...change, rev: d.rev + 1, updated_at: now() });
      emit({ type: 'draft_changed', draft_id, gone: change === null });
      changed([d.thread_id!]);
    },
    draftLeft(subject, html, to = []) {
      const t = named(subject) ?? newThread(accounts[0]!.id, subject);
      Object.assign(add(t, { from: 'me', ago: 0, body: html }, [role(t.account, 'drafts')], now(), false), { to });
      changed([t.id]);
    },
    join(subject, other) {
      const [a, b] = [named(subject), named(other)];
      if (!a || !b) return;
      for (const m of inThread(a.id)) m.thread = b.id;
      threads.delete(a.id);
      joined.set(a.id, b.id);
      changed([a.id, b.id]);
    },
    texts(subject, here) {
      const t = named(subject);
      for (const m of t ? inThread(t.id) : []) {
        if (!here) absent.add(m.id);
        else if (absent.delete(m.id)) emit({ type: 'body_ready', message_id: m.id });
      }
    },
    receive: (subject, body, from = { name: 'Kofi Mensah', email: people.kofi[1] }, to) => arrive(named(subject) ?? newThread(accounts[0]!.id, subject, { category: contacts.find((c) => c.email === from.email)?.category ?? 'primary' }), from, body, to),
    status(change, account) {
      const c = change.error?.certificate;
      if (c) shown.set(exceptionKey(c.host, c.port, c.sha256), c);
      for (const a of accounts) if (account === undefined || a.id === account) {
        setStatus(a.id, change);
        if (change.state) upload(a.id);
      }
    },
    stored(change) {
      if (change.settings) settings = { ...settings, ...change.settings };
      const { account } = change;
      if (account) accounts = accounts.map((a) => (a.id === account.id ? { ...a, caps: account.config ? capsOf(account.config) : a.caps, ...account } : a));
      emit({ type: 'accounts_changed' });
    },
    bridge(change) { bridge = { ...bridge, ...change }; },
    coverage(c) { coverage = c; for (const a of accounts) emit({ type: 'coverage_changed', account_id: a.id, error: null }); },
    crowd(n) { crowd = n; changed([]); },
    store(state) { store = state; emit(state === 'locked' ? { type: 'locked' } : { type: 'settings_changed' }); },
    browser(error) {
      for (const [flow, timer] of flows) { clearTimeout(timer); emit({ type: 'oauth', flow, error: error ?? null }); }
      flows.clear();
    },
    settings(change) { settings = { ...settings, ...change }; emit({ type: 'settings_changed' }); },
  };
  return { handlers, puppets };
}
