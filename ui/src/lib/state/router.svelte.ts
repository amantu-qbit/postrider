// The current place, kept in the URL hash so that back and forward work as expected.
import { dateKey, dayOf, MODES, type Mode } from '$lib/util/calendar';
import type { Category, MailboxRole, View } from '$lib/ipc/client';
import { prefs } from './prefs.svelte';

export type SettingsTab =
  | 'general' | 'accounts' | 'compose' | 'filters' | 'labels' | 'contacts' | 'security' | 'notifications' | 'shortcuts' | 'about';

export type Route =
  | { page: 'mail'; view: View; thread: number | null }
  /** `date`: a day that is shown, as `2026-03-01`. */
  | { page: 'calendar'; mode: Mode; date: string }
  | { page: 'settings'; tab: SettingsTab }
  | { page: 'add_account' };

const ROLES: readonly MailboxRole[] = ['inbox', 'archive', 'drafts', 'sent', 'trash', 'junk', 'all', 'flagged', 'important'];
const CATEGORIES: readonly Category[] = ['primary', 'social', 'promotions', 'updates', 'forums'];
const TABS: readonly SettingsTab[] = ['general', 'accounts', 'compose', 'filters', 'labels', 'contacts', 'security', 'notifications', 'shortcuts', 'about'];

export const INBOX: Extract<View, { type: 'role' }> = { type: 'role', role: 'inbox', account_id: null, category: null };

/**
 * What was searched for, by number. A search often is a name or an address, and the address of a page
 * goes into the history that the webview keeps.
 */
const searches: string[] = [];
function numberOf(query: string): number {
  const at = searches.indexOf(query);
  return at >= 0 ? at : searches.push(query) - 1;
}

export function toPath(r: Route): string {
  if (r.page === 'settings') return `/settings/${r.tab}`;
  if (r.page === 'add_account') return '/add-account';
  if (r.page === 'calendar') return `/calendar/${r.mode}/${r.date}`;
  return viewPath(r.view) + (r.thread === null ? '' : `/t/${r.thread}`);
}

export function viewPath(v: View): string {
  if (v.type === 'mailbox') return `/box/${v.mailbox_id}`;
  const account = v.account_id === null ? '' : `/u/${v.account_id}`;
  switch (v.type) {
    case 'role': return `${account}/${v.role}${v.category ? `/${v.category}` : ''}`;
    case 'search': return `${account}/search/${numberOf(v.query)}`;
    // `/all` is the mailbox role, so the view across mailboxes needs its own word.
    case 'all': return `${account}/everything`;
    default: return `${account}/${v.type}`;
  }
}

/** Unknown or damaged paths lead to the inbox. */
export function parsePath(path: string): Route {
  const seg = path.replace(/^#?\/?/, '').split('/');
  let i = 0;
  const next = () => seg[i++] ?? '';
  const id = (s: string) => (/^\d{1,15}$/.test(s) ? Number(s) : null);

  let account_id: number | null = null;
  let head = next();
  if (head === 'settings') {
    const tab = next() as SettingsTab;
    return { page: 'settings', tab: TABS.includes(tab) ? tab : 'general' };
  }
  if (head === 'add-account') return { page: 'add_account' };
  if (head === 'calendar') {
    const mode = next() as Mode, date = next();
    return { page: 'calendar', mode: MODES.includes(mode) ? mode : 'week', date: dayOf(date) ? date : dateKey(new Date()) };
  }
  if (head === 'u') {
    account_id = id(next());
    head = next();
  }

  let view: View = { ...INBOX, account_id };
  if (head === 'box') {
    const mailbox_id = id(next());
    if (mailbox_id !== null) view = { type: 'mailbox', mailbox_id };
  } else if (head === 'search') {
    // After a restart nobody knows any more what it was. Words are only there if someone typed them.
    const text = next();
    let query: string | undefined = '';
    try { query = /^\d+$/.test(text) ? searches[Number(text)] : decodeURIComponent(text); } catch { /* damaged escape: an empty search */ }
    if (query !== undefined) view = { type: 'search', query, account_id };
  } else if (head === 'starred' || head === 'snoozed' || head === 'scheduled' || head === 'outbox') {
    view = { type: head, account_id };
  } else if (head === 'everything') {
    view = { type: 'all', account_id };
  } else if (ROLES.includes(head as MailboxRole)) {
    const c = seg[i] as Category;
    const category = CATEGORIES.includes(c) ? (i++, c) : null;
    view = { type: 'role', role: head as MailboxRole, account_id, category };
  }
  return { page: 'mail', view, thread: next() === 't' ? id(next()) : null };
}

export const sameView = (a: View, b: View): boolean => viewPath(a) === viewPath(b);

class Router {
  route = $state.raw<Route>(parsePath(typeof location === 'undefined' ? '' : location.hash));
  readonly view = $derived(this.route.page === 'mail' ? this.route.view : null);
  readonly thread = $derived(this.route.page === 'mail' ? this.route.thread : null);

  /** The mail that was shown last, for the way back from the settings. */
  mail: Extract<Route, { page: 'mail' }> = this.route.page === 'mail' ? this.route : { page: 'mail', view: INBOX, thread: null };

  /** The same for the calendar: how it was looked at last. The day is always today again after a restart. */
  calendar: Extract<Route, { page: 'calendar' }> | null = this.route.page === 'calendar' ? this.route : null;

  /** Set by `holdWhile` while a form has input that would be lost: asks, and answers whether to go on. */
  hold: (() => Promise<boolean>) | null = null;

  constructor() {
    if (typeof window !== 'undefined') {
      // Every place has one address, also the one where it all begins, and words that somebody typed do not stay in it.
      history.replaceState(null, '', `#${toPath(this.route)}`);
      window.addEventListener('popstate', () => {
        const to = parsePath(location.hash);
        history.replaceState(null, '', `#${toPath(to)}`);
        if (!this.hold) return void this.#show(to);
        // The address has changed already. It goes back until the user has decided.
        history.pushState(null, '', `#${toPath(this.route)}`);
        this.go(to);
      });
    }
  }

  go(route: Route, replace = false): void {
    const hold = this.hold;
    if (hold && toPath(route) !== toPath(this.route)) {
      return void hold().then((leave) => { if (leave) { this.hold = null; this.go(route, replace); } });
    }
    const hash = `#${toPath(route)}`;
    if (hash !== location.hash) history[replace ? 'replaceState' : 'pushState'](null, '', hash);
    this.#show(route);
  }
  #show(route: Route): void {
    this.route = route;
    if (route.page === 'mail') this.mail = route;
    else if (route.page === 'calendar') this.calendar = route;
  }
  openView(view: View): void {
    this.go({ page: 'mail', view, thread: null });
  }
  openThread(thread: number | null, replace = false): void {
    this.go({ page: 'mail', view: this.view ?? INBOX, thread }, replace);
  }
  openCalendar(): void {
    this.go(this.calendar ?? { page: 'calendar', mode: prefs.value.calendar, date: dateKey(new Date()) });
  }
  settings(tab: SettingsTab = 'general'): void {
    this.go({ page: 'settings', tab });
  }

  /** The account that something has to be done about. Its card in the settings takes it from here. */
  troubled = $state<number | null>(null);
  /** To the place where the user can put an account right, and at once to what helps. */
  putRight(account: number): void {
    this.troubled = account;
    this.settings('accounts');
  }

  /** Somebody there is something to decide about: which of the keys for the address is right. The list of keys takes it from here. */
  doubted = $state<string | null>(null);
  /** To the key that is not used for this address, which is the one to look at. */
  keysOf(email: string): void {
    this.doubted = email;
    this.settings('security');
  }
}

export const router = new Router();
