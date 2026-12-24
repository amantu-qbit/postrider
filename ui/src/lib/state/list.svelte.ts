// A window onto a list that may have hundreds of thousands of rows. Only pages near the viewport
// are kept, so memory does not depend on the size of the mailbox.
import { engine } from '$lib/i18n/engine';
import { rpc, RpcError, type AppEvent, type Coverage, type Target, type ThreadPage, type ThreadRow, type View } from '$lib/ipc/client';
import { sameView, viewPath } from './router.svelte';

export const PAGE = 50;
const KEEP_PAGES = 12;
/** Rows that are loaded before the user gets there. */
const AHEAD = 15;
/** Read at a time when many are needed. The engine gives no more than 500 rows. */
const READ_PAGES = 10;
const REMEMBER_VIEWS = 8;

type Fetch = (view: View, offset: number, limit: number) => Promise<ThreadPage>;
/** A gap: the conversation that was here has turned up on another page. */
type Rows = readonly (ThreadRow | undefined)[];
type Pages = ReadonlyMap<number, Rows>;
interface Range { first: number; last: number }
interface Remembered { page: ThreadPage; range: Range; scroll: number }

const pageOf = (index: number): number => Math.floor(index / PAGE);

export class ThreadList {
  view = $state.raw<View | null>(null);
  total = $state(0);
  unread = $state(0);
  /** Whether this is all there is, or more may be on the server. */
  coverage = $state<Coverage>('complete');
  /** Why the server could not be asked for more, if it was tried. */
  problem = $state<string | null>(null);
  queryError = $state<string | null>(null);
  /** Why the list may not be up to date. */
  error = $state<string | null>(null);
  /** The first row that can be seen. */
  get first(): number {
    return this.#range.first;
  }
  /** `false` until the first page of the current view is here. */
  loaded = $state(false);
  pages = $state.raw<Pages>(new Map());

  /** Called when rows were inserted or removed above the viewport, so it can compensate. */
  onshift: (rows: number) => void = () => {};
  /** Called with the keys of rows that are not in the list any more. */
  onleave: (keys: number[]) => void = () => {};
  /** Where to scroll when a view is opened. */
  startScroll = 0;
  /** The row the keyboard is on. Its page is kept, wherever the viewport goes. */
  pin = -1;

  #upTo = 0;
  #fetch: Fetch;
  /** Goes up with every view, so that answers for one that was left are recognised. */
  #visit = 0;
  /** Goes up with every refresh, too. A page asked for before it describes the list as it was. */
  #state = 0;
  #inflight = new Set<number>();
  /** Pages from after the last refresh. The others are shown as they were until the user gets there. */
  #fresh = new Set<number>();
  #range: Range = { first: 0, last: PAGE - 1 };
  #remembered = new Map<string, Remembered>();
  #refresh: Promise<void> | null = null;
  #again = false;

  constructor(fetch: Fetch = (view, offset, limit) => rpc('threads.list', { view, offset, limit })) {
    this.#fetch = fetch;
  }

  row(index: number): ThreadRow | undefined {
    return this.pages.get(pageOf(index))?.[index % PAGE];
  }
  /**
   * What tells a row from the others. Where mail waits to be sent, two of them can belong to one
   * conversation. There it is the entry of the outbox, below zero, so that it is never taken for a
   * conversation.
   */
  key(row: ThreadRow): number {
    const waiting = this.view?.type === 'outbox' || this.view?.type === 'scheduled';
    return waiting && row.outbox_id !== null ? -row.outbox_id : row.id;
  }

  /** Position of a row by its key, or -1 if it is not loaded. */
  at(key: number): number {
    return this.#find((r) => this.key(r) === key);
  }
  /** Position of a conversation, or of its first row if there are several. */
  indexOf(id: number): number {
    return this.#find((r) => r.id === id);
  }
  #find(test: (r: ThreadRow) => boolean): number {
    let found = -1;
    for (const [p, rows] of this.pages) {
      const i = rows.findIndex((r) => r !== undefined && test(r));
      if (i >= 0 && (found < 0 || p * PAGE + i < found)) found = p * PAGE + i;
    }
    return found;
  }

  /** Everything in the view as it was last shown. Mail that arrives after that is not meant. */
  everything(): Target | null {
    return this.view && { type: 'everything', view: this.view, up_to: this.#upTo };
  }

  /** Conversations that are loaded and known to be in the list now, in its order. */
  *loadedRows(): Generator<ThreadRow> {
    const { pages } = this;
    for (const p of [...this.#fresh].sort((a, b) => a - b)) for (const r of pages.get(p) ?? []) if (r) yield r;
  }
  /** What is known of these rows, also of those that have been scrolled past. */
  known(keys: ReadonlySet<number>): ThreadRow[] {
    return [...this.pages.values()].flatMap((rows) => rows.flatMap((r) => (r && keys.has(this.key(r)) ? r : [])));
  }

  /** All rows `first..=last`: those that are loaded at once, then the others. */
  async *between(first: number, last: number): AsyncGenerator<ThreadRow[]> {
    const { view, pages } = this;
    const visit = this.#visit;
    const missing: number[] = [];
    const here: ThreadRow[] = [];
    for (let p = pageOf(first); p <= pageOf(last); p++) {
      const rows = this.#fresh.has(p) ? pages.get(p) : undefined;
      if (!rows) missing.push(p);
      else for (const [i, r] of rows.entries()) if (r && p * PAGE + i >= first && p * PAGE + i <= last) here.push(r);
    }
    yield here;
    for (let i = 0; view && i < missing.length; ) {
      // Pages that follow each other are read in one go, but not too many.
      let n = 1;
      while (n < READ_PAGES && missing[i + n] === missing[i]! + n) n++;
      const from = missing[i]! * PAGE;
      const { items } = await this.#fetch(view, from, n * PAGE);
      if (visit !== this.#visit) return;
      yield items.filter((_, k) => from + k >= first && from + k <= last);
      i += n;
    }
  }

  /** Switch to another view. A recently visited one appears at once and is refreshed behind it. */
  open(view: View, scroll = 0): void {
    if (this.view && sameView(this.view, view)) return;
    this.close(scroll);
    this.view = view;
    const known = this.#remembered.get(viewPath(view));
    this.startScroll = known?.scroll ?? 0;
    this.#range = known?.range ?? { first: 0, last: PAGE - 1 };
    if (known) this.#apply(known.page, pageOf(this.#range.first));
    this.#fresh.clear();
    void this.refresh();
  }
  /** Nobody looks at the list any more, or hears of its changes. */
  close(scroll = 0): void {
    this.#remember(scroll);
    this.#visit++;
    this.#state++;
    this.#inflight.clear();
    this.#fresh.clear();
    this.#refresh = null;
    this.#again = false;
    this.view = null;
    this.error = this.problem = this.queryError = null;
    this.pages = new Map();
    this.total = this.unread = this.#upTo = 0;
    this.coverage = 'complete';
    this.loaded = false;
    this.pin = -1;
  }

  #remember(scroll: number): void {
    const range = this.#range;
    const items: ThreadRow[] = [];
    for (let p = pageOf(range.first); p <= pageOf(range.last); p++) for (const r of this.pages.get(p) ?? []) if (r) items.push(r);
    if (!this.view || !this.loaded || items.length === 0) return;
    const key = viewPath(this.view);
    this.#remembered.delete(key);
    this.#remembered.set(key, { page: { total: this.total, unread: this.unread, coverage: this.coverage, up_to: this.#upTo, query_error: this.queryError, items }, range, scroll });
    const oldest = this.#remembered.keys().next().value;
    if (this.#remembered.size > REMEMBER_VIEWS && oldest !== undefined) this.#remembered.delete(oldest);
  }

  /** Mail of any other account is not to come back, not even until a view that was visited before is refreshed. */
  keep(accounts: ReadonlySet<number>): void {
    for (const [key, { page }] of this.#remembered) if (page.items.some((r) => !accounts.has(r.account_id))) this.#remembered.delete(key);
  }
  /** Forget everything, remembered views as well, e.g. when the store is locked. */
  clear(): void {
    this.close();
    this.#remembered.clear();
  }

  /** The viewport shows rows `first..=last`; load what is missing there and just beyond. */
  show(first: number, last: number): void {
    this.#range = { first, last };
    if (!this.loaded) return;
    for (let p = pageOf(Math.max(0, first - AHEAD)); p <= pageOf(Math.min(last + AHEAD, this.total - 1)); p++) {
      if (!this.#fresh.has(p) && !this.#inflight.has(p)) void this.#load(p);
    }
  }

  async #load(p: number): Promise<void> {
    const state = this.#state;
    this.#inflight.add(p);
    try {
      const page = await this.#fetch(this.view!, p * PAGE, PAGE);
      if (state === this.#state) this.#apply(page, p);
    } catch (e) {
      if (state === this.#state) this.error = engine(RpcError.from(e).message);
    } finally {
      if (state === this.#state) this.#inflight.delete(p);
    }
  }

  /**
   * Fetch the visible part again. Calls during a refresh are combined into one more after it, because
   * what they are about may be missing in the answer that is on its way.
   */
  refresh(): Promise<void> {
    if (this.#refresh) {
      this.#again = true;
      return this.#refresh;
    }
    const visit = this.#visit;
    const run = async () => {
      do {
        this.#again = false;
        await this.#reload(visit);
      } while (this.#again && visit === this.#visit);
      if (visit !== this.#visit) return;
      this.#refresh = null;
      // The user may have scrolled on in the meantime.
      this.show(this.#range.first, this.#range.last);
    };
    return (this.#refresh = run());
  }

  async #reload(visit: number): Promise<void> {
    const { view, total } = this;
    const { first, last } = this.#range;
    if (!view) return;
    // What the user looks at stays where it is, unless that is the top of the list.
    const seen: { key: number; index: number }[] = [];
    for (let index = first; first > 0 && index <= last; index++) {
      const row = this.row(index);
      if (row) seen.push({ key: this.key(row), index });
    }
    const read = async (index: number) => {
      const from = pageOf(index);
      const page = await this.#fetch(view, from * PAGE, (pageOf(index + last - first) - from + 1) * PAGE);
      return { page, from, now: this.#place(seen, page.items, from * PAGE) };
    };
    try {
      let { page, from, now } = await read(first);
      if (now === null && seen.length > 0 && page.total !== total) {
        // More has come or gone above than a page holds. So much further down or up it should be.
        const other = await read(Math.max(0, Math.min(first + page.total - total, page.total - 1)));
        if (other.now !== null || page.items.length === 0) ({ page, from, now } = other);
      }
      if (visit !== this.#visit) return;
      // Pages requested before this point describe the list as it was; they are dropped.
      this.#state++;
      this.#inflight.clear();
      this.#fresh.clear();
      this.error = null;
      this.#apply(page, from);
      if (now !== null && now !== first) {
        this.#range = { first: now, last: now + last - first };
        this.onshift(now - first);
      }
    } catch (e) {
      if (visit === this.#visit) this.error = engine(RpcError.from(e).message);
    }
  }

  /**
   * Where the first row of the viewport is now. If its conversation is gone, or has moved to the top
   * because somebody has answered, it is the one below: that is how the gap closes for the eye.
   */
  #place(seen: readonly { key: number; index: number }[], items: readonly ThreadRow[], offset: number): number | null {
    const now = new Map(items.map((r, i) => [this.key(r), offset + i]));
    const still = seen.flatMap(({ key, index }) => { const at = now.get(key); return at === undefined ? [] : { at, index }; });
    // One that has moved away is not followed by its old neighbour any more.
    const steady = still.find((s, i) => { const next = still[i + 1]; return next && next.at > s.at && next.at - s.at <= next.index - s.index; });
    return (steady ?? (still.length === 1 ? still[0] : undefined))?.at ?? null;
  }

  #apply(page: ThreadPage, firstPage: number): void {
    const old = this.pages;
    const pages = new Map(old);
    const here = new Set<number>();
    // Two rows with one key would stop the whole page, so the second one stays a gap.
    const items = page.items.map((r) => { const key = this.key(r); if (here.has(key)) return undefined; here.add(key); return r; });
    // Between two answers a conversation can move from one page to another. It is shown once.
    for (const [p, rows] of old) if (rows.some((r) => r && here.has(this.key(r)))) pages.set(p, rows.map((r) => (r && here.has(this.key(r)) ? undefined : r)));
    const count = Math.max(1, Math.ceil(page.items.length / PAGE));
    for (let i = 0; i < count; i++) {
      pages.set(firstPage + i, items.slice(i * PAGE, (i + 1) * PAGE));
      this.#fresh.add(firstPage + i);
    }
    // There is nothing beyond the end, whatever was there before.
    for (const [p, rows] of pages) {
      const rest = page.total - p * PAGE;
      if (rest <= 0 && p > 0) { pages.delete(p); this.#fresh.delete(p); }
      else if (rows.length > rest) pages.set(p, rows.slice(0, Math.max(0, rest)));
    }
    const left = this.#left(old, here, firstPage, count, firstPage * PAGE + page.items.length >= page.total);
    if (pages.size > KEEP_PAGES) {
      const centre = pageOf((this.#range.first + this.#range.last) / 2);
      const far = [...pages.keys()].filter((p) => p !== pageOf(this.pin)).sort((a, b) => Math.abs(b - centre) - Math.abs(a - centre));
      for (const p of far.slice(0, pages.size - KEEP_PAGES)) {
        pages.delete(p);
        this.#fresh.delete(p);
      }
    }
    this.pages = pages;
    this.total = page.total;
    this.unread = page.unread;
    this.coverage = page.coverage;
    // Only the first page is as new as the list looks; a later one may have been read after new mail came.
    if (firstPage === 0 || this.#upTo === 0) this.#upTo = page.up_to;
    this.queryError = page.query_error;
    this.loaded = true;
    if (left.length > 0) this.onleave(left);
  }

  /**
   * Rows that were on these pages and have left the list. Those below the last one that is still here
   * may have moved on to the next page, unless this is the end.
   */
  #left(old: Pages, here: ReadonlySet<number>, firstPage: number, count: number, end: boolean): number[] {
    const before: number[] = [];
    for (let i = 0; i < count; i++) for (const r of old.get(firstPage + i) ?? []) if (r) before.push(this.key(r));
    return before.slice(0, end ? undefined : before.findLastIndex((k) => here.has(k)) + 1).filter((k) => !here.has(k));
  }

  /** Ask the servers, not only the store. */
  syncing = $state(false);
  async sync(): Promise<void> {
    if (this.syncing) return;
    this.syncing = true;
    const v = this.view;
    try {
      await rpc('accounts.sync_now', { account_id: v && v.type !== 'mailbox' ? v.account_id : null });
      await this.refresh();
    } finally {
      this.syncing = false;
    }
  }

  /** Whether mail of an account can be in the view. */
  covers(account_id: number): boolean {
    const v = this.view;
    return v !== null && (v.type === 'mailbox' || v.account_id === null || v.account_id === account_id);
  }
  /** Whether an engine event can affect what is shown. */
  concerns(e: Extract<AppEvent, { type: 'threads_changed' }>): boolean {
    if (this.view?.type === 'mailbox') return e.mailbox_ids.includes(this.view.mailbox_id);
    return this.covers(e.account_id);
  }
}

export const list = new ThreadList();
