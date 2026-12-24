// What the whole UI shares: accounts, mailboxes, settings, connection state.
import { engine } from '$lib/i18n/engine';
import {
  connect, rpc, shell, startAnew, RpcError,
  type Account, type AppEvent, type Bootstrap, type ComposeFrom, type Mailbox, type MailboxRole, type OutboxItem,
  type Platform, type Settings, type StoreState, type SyncStatus, type TabCount, type Template,
} from '$lib/ipc/client';
import { language } from '$lib/i18n/i18n.svelte';
import { isDamage } from '$lib/util/syncline';
import { prefs } from './prefs.svelte';
import { zoom } from './zoom.svelte';

type Listener = (e: AppEvent) => void;

class AppState {
  /** `open` is the normal state; in every other one there is no mail to show. */
  phase = $state<'loading' | 'failed' | StoreState>('loading');
  failure = $state('');
  platform = $state<Platform>('web');
  version = $state('');
  resourceBase = $state('');
  accounts = $state.raw<Account[]>([]);
  mailboxes = $state.raw<Mailbox[]>([]);
  templates = $state.raw<Template[]>([]);
  /** What is on its way, and what the user still has to deal with. */
  outbox = $state.raw<OutboxItem[]>([]);
  tabs = $state.raw<TabCount[]>([]);
  sync = $state.raw<ReadonlyMap<number, SyncStatus>>(new Map());
  settings = $state.raw<Settings>({} as Settings);
  /** A passphrase protects the store, so it can be locked. */
  passphrase = $state(false);
  /** Something could not be read because the database is damaged, whoever wanted it. */
  damaged = $state(false);

  readonly active = $derived(this.accounts.filter((a) => a.enabled));
  /** Accounts are only told apart in the UI when there is more than one. */
  readonly multi = $derived(this.active.length > 1);
  readonly accountById = $derived(new Map(this.accounts.map((a) => [a.id, a])));
  readonly mailboxById = $derived(new Map(this.mailboxes.map((m) => [m.id, m])));
  /** The dark theme is showing, whether chosen or taken from the system. */
  dark = $state(false);
  readonly inboxUnread = $derived(this.unread('inbox'));

  #listeners = new Set<Listener>();
  #media = typeof matchMedia === 'function' ? matchMedia('(prefers-color-scheme: dark)') : null;

  async start(): Promise<void> {
    this.#media?.addEventListener('change', () => this.#applyLook());
    try {
      await connect((e) => this.#onEvent(e), (e) => { if (isDamage(e)) this.damaged = true; });
      void zoom.learn();
      await this.reload();
    } catch (e) {
      this.failure = engine(RpcError.from(e).message);
      this.phase = 'failed';
    }
  }

  /** Ask for everything again. Also tries once more to read a key that was missing. */
  reload(): Promise<void> {
    const loaded = this.#ask(rpc('app.bootstrap'), this.#load);
    this.#loading = loaded.catch(() => {});
    return loaded;
  }
  unlock(passphrase: string): Promise<void> {
    return this.#ask(rpc('app.unlock', { passphrase }), this.#load);
  }
  /** Set or change the passphrase, or remove it with `next: null`. */
  async setPassphrase(current: string | null, next: string | null): Promise<void> {
    await rpc('app.set_passphrase', { current, new: next });
    await this.reload();
  }
  /** Erase this device and start over. The caller has asked the user. */
  async reset(): Promise<void> {
    await this.#ask(rpc('app.reset'), this.#load);
    prefs.clear();
  }

  /** Numbers the questions. Answers can overtake each other, and nothing is replaced by something older. */
  #asked = 0;
  /** The questions whose answers are on the screen. */
  #known = { everything: 0, mailboxes: 0, settings: 0 };
  #open = 0;
  #told: AppEvent[] = [];

  /** The engine goes on while it answers: what it tells in the meantime can be newer than the answer. */
  async #ask<T>(question: Promise<T>, use: (answer: T, asked: number) => void): Promise<void> {
    const asked = ++this.#asked;
    const from = this.#told.length;
    this.#open++;
    try {
      use(await question, asked);
      for (const e of this.#told.slice(from)) this.#take(e);
    } finally {
      if (--this.#open === 0) this.#told = [];
    }
  }

  #load = (b: Bootstrap, asked: number): void => {
    const known = this.#known;
    if (asked < known.everything) return;
    known.everything = asked;
    this.#show(b.mailboxes, asked);
    if (asked > known.settings) {
      known.settings = asked;
      this.#stored = b.settings;
    }
    this.platform = b.platform;
    this.version = b.version;
    this.resourceBase = b.resource_base;
    this.passphrase = b.passphrase_set;
    this.accounts = b.accounts;
    this.templates = b.templates;
    this.tabs = b.tabs;
    this.outbox = b.outbox;
    this.sync = new Map(b.sync.map((s) => [s.account_id, s]));
    this.phase = b.store;
    this.#applySettings();
  };
  #show = (mailboxes: Mailbox[], asked: number): void => {
    if (asked < this.#known.mailboxes) return;
    this.#known.mailboxes = asked;
    this.mailboxes = mailboxes;
  };

  /** Subscribe to engine events. Returns the function that unsubscribes. */
  on(listener: Listener): () => void {
    this.#listeners.add(listener);
    return () => this.#listeners.delete(listener);
  }

  #onEvent(e: AppEvent): void {
    if (this.#open > 0) this.#told.push(e);
    this.#take(e);
    switch (e.type) {
      case 'mailboxes_changed':
        void this.#ask(rpc('mailboxes.list'), this.#show).catch(() => {});
        break;
      case 'accounts_changed':
      case 'settings_changed':
      case 'unlocked':
        // Fails only while the store is being locked, and then `locked` follows.
        void this.reload().catch(() => {});
        break;
      case 'locked': {
        // Whatever was asked before that is not shown any more.
        const now = ++this.#asked;
        this.#known = { everything: now, mailboxes: now, settings: now };
        this.#told = [];
        this.accounts = [];
        this.mailboxes = [];
        this.outbox = [];
        this.tabs = [];
        this.phase = 'locked';
        break;
      }
    }
    for (const l of this.#listeners) l(e);
    // Not before the others have put down what has to be there again after unlocking.
    if (e.type === 'locked' && !__DEMO__) startAnew();
  }
  /** What an event brings itself. It can be put on top of an older answer once more. */
  #take(e: AppEvent): void {
    switch (e.type) {
      case 'counts': {
        const by = new Map(e.counts.map((c) => [c.mailbox_id, c]));
        this.mailboxes = this.mailboxes.map((m) => {
          const c = by.get(m.id);
          return c && (c.total !== m.total || c.unread !== m.unread) ? { ...m, total: c.total, unread: c.unread } : m;
        });
        if (e.tabs.length > 0) {
          const key = (t: TabCount) => `${t.account_id}/${t.category}`;
          this.tabs = [...new Map([...this.tabs, ...e.tabs].map((t) => [key(t), t])).values()];
        }
        break;
      }
      case 'sync':
        this.sync = new Map(this.sync).set(e.status.account_id, e.status);
        break;
      case 'outbox': {
        const rest = this.outbox.filter((o) => o.id !== e.item.id);
        const settled = e.item.state === 'cancelled' || (e.item.state === 'sent' && e.item.rejected.length === 0);
        this.outbox = settled ? rest : [...rest, e.item];
        break;
      }
    }
  }

  /** The settings as the engine has them, and the changes it has not answered yet. */
  #stored = {} as Settings;
  #changes: Partial<Settings>[] = [];
  #turn: Promise<unknown> = Promise.resolve();
  /** The last time everything was asked for. What somebody else has changed is in the answer. */
  #loading: Promise<unknown> = Promise.resolve();

  /**
   * Takes effect at once. If it cannot be saved, it is taken back and the caller is told. The engine gets
   * all settings each time, so a change waits for the one before it, and for news of what has been changed
   * elsewhere: each would undo the other otherwise.
   */
  save(patch: Partial<Settings>): Promise<void> {
    this.#changes.push(patch);
    this.#applySettings();
    const saved = this.#turn.then(async () => {
      try {
        for (let seen: unknown; seen !== this.#loading; ) await (seen = this.#loading);
        // Numbered when it is asked: a change made elsewhere can be told of while the answer is on its way.
        const asked = ++this.#asked;
        this.#stored = await rpc('settings.set', { ...this.#stored, ...patch });
        // Another answer has come first, and nobody can tell which of the two is newer.
        if (asked < this.#known.settings) void this.reload().catch(() => {});
        else this.#known.settings = asked;
      } finally {
        this.#changes = this.#changes.filter((c) => c !== patch);
        this.#applySettings();
      }
    });
    this.#turn = saved.catch(() => {});
    return saved;
  }

  #applySettings(): void {
    this.settings = Object.assign({}, this.#stored, ...this.#changes);
    this.#applyLook();
    // While it is locked, nobody can say what was chosen. What it was the last time goes on.
    if (this.phase === 'open' && this.settings.language !== undefined) void language.use(this.settings.language);
  }

  #applyLook(): void {
    const { theme, density } = this.settings;
    const dark = theme === 'dark' || (theme !== 'light' && (this.#media?.matches ?? false));
    this.dark = dark;
    const root = document.documentElement;
    root.dataset.theme = dark ? 'dark' : 'light';
    root.dataset.density = density ?? 'default';
  }

  /** The mailbox with a role, in one account. */
  role(role: MailboxRole, accountId: number): Mailbox | undefined {
    return this.mailboxes.find((m) => m.account_id === accountId && m.role === role);
  }

  unread(role: MailboxRole, accountId: number | null = null): number {
    return this.#sum(role, accountId, 'unread');
  }
  total(role: MailboxRole, accountId: number | null = null): number {
    return this.#sum(role, accountId, 'total');
  }
  #sum(role: MailboxRole, accountId: number | null, key: 'unread' | 'total'): number {
    let n = 0;
    for (const m of this.mailboxes) {
      if (m.role !== role || (accountId !== null && m.account_id !== accountId)) continue;
      if (this.accountById.get(m.account_id)?.enabled) n += m[key];
    }
    return n;
  }

  /** Messages being written are stored first. If that fails, the user decides. */
  async lock(): Promise<void> {
    if (await composeRequests.flush('lock')) await rpc('app.lock');
  }

  setBadge(n: number): void {
    shell().setBadge(n);
  }
}

export const app = new AppState();

/** Where writing can start: something new, or a draft that exists already. `foreign`: the one another device left in this conversation. */
export type ComposeSource = ComposeFrom | { type: 'draft'; draft_id: number } | { type: 'foreign'; thread_id: number };

/** What ends writing from outside. */
export type Ending = 'lock' | 'close';

/** Set by the composers; lets any part of the UI start writing without importing the editor. */
export const composeRequests: {
  open: (from: ComposeSource) => void;
  /** Stores everything that is being written. Resolves with `false` if the user would rather stay. `stay` is called before anything that takes the user, or longer than the disk. */
  flush: (before: Ending, stay?: () => void) => Promise<boolean>;
  /** Closes these drafts if they are open, because something is done to them elsewhere. Resolves with those that could be stored before. */
  release: (draft_ids: number[]) => Promise<number[]>;
} = { open: () => {}, flush: () => Promise.resolve(true), release: (ids) => Promise.resolve(ids) };
