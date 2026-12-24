// The calendars of the demo: an own little store with series, exceptions and undo. All names are invented.
import type { Account, Address, ApiError, AppEvent, Calendar, CalendarAccess, CalendarOffer, CalendarSource, EventDetail, EventFields, EventRef, EventState, InviteResponse, Occurrence, Repeat, Methods } from '../api.gen';
import { people, ME } from './data';

type CalendarMethods = Extract<keyof Methods, `calendars.${string}` | `events.${string}`>;
export type CalendarHandlers = { [K in CalendarMethods]: (req: Methods[K]['req']) => Methods[K]['res'] | Promise<Methods[K]['res']> };

interface Stored {
  id: number; uid: string; calendar_id: number; fields: EventFields; status: EventDetail['status'];
  organizer: Address | null; attendees: EventDetail['attendees']; my_response: InviteResponse | null;
  state: EventState; theirs: EventFields | null;
  /** By the time at which they would begin. `null`: it does not take place. */
  other: Map<number, EventFields | null>;
}
export interface Invited { uid: string; title: string; start: number; end: number; all_day: boolean; location: string | null; organizer: Address | null; attendees: EventDetail['attendees'] }
export interface DemoCalendar {
  handlers: CalendarHandlers;
  /** The event of an invitation, if it is in a calendar. */
  placeOf(uid: string | null): EventRef | null;
  answered(i: Invited, response: InviteResponse, calendar_id: number | undefined): void;
  fill(): void;
  /** For tests: somebody else has changed this event, too, or a server cannot be reached. */
  conflict(title: string): void;
  trouble(error: ApiError | null): void;
  remind(title: string): void;
}
interface Host { emit: (e: AppEvent) => void; accounts: () => Account[]; fail: (kind: ApiError['kind'], message: string) => never; browse: () => { flow: string; auth_url: string } }

const DAY = 86400;
const at = (day: number, hour: number, minute = 0): number => { const d = new Date(); return Math.floor(new Date(d.getFullYear(), d.getMonth(), d.getDate() + day, hour, minute).getTime() / 1000); };
const whole = (day: number): number => { const d = new Date(); return Date.UTC(d.getFullYear(), d.getMonth(), d.getDate() + day) / 1000; };

export function createCalendar(host: Host): DemoCalendar {
  const { emit } = host;
  // Said like this, what comes after it knows that it does not go on.
  const fail: Host['fail'] = host.fail;
  let seq = 0;
  const id = () => ++seq;
  let sources: CalendarSource[] = [];
  let calendars: Calendar[] = [];
  let events: Stored[] = [];
  const undo = new Map<number, () => void>();
  /** Found by looking for them. */
  const found = new Map<number, CalendarAccess>();

  const zone = () => new Intl.DateTimeFormat().resolvedOptions().timeZone;
  const fields = (title: string, start: number, end: number, more: Partial<EventFields> = {}): EventFields =>
    ({ title, start, end, location: '', description: '', url: '', all_day: false, zone: more.all_day ? null : zone(), repeat: { type: 'never' }, reminders: [10], busy: true, private: false, ...more });
  const every = (unit: 'day' | 'week' | 'month' | 'year', more: object = {}): Repeat => ({ type: 'rule', every: unit, interval: 1, weekdays: [], same_weekday: false, until: null, count: null, ...more });
  function put(calendar_id: number, f: EventFields, more: Partial<Stored> = {}): Stored {
    const e: Stored = { id: id(), uid: `${id()}@demo.example`, calendar_id, fields: f, status: 'confirmed', organizer: null, attendees: [], my_response: null, state: 'synced', theirs: null, other: new Map(), ...more };
    events.push(e);
    return e;
  }
  function source(account: Account | null, name: string, hostname: string): CalendarSource {
    const s: CalendarSource = { id: id(), account_id: account?.id ?? null, name, host: hostname, syncing: false, error: null, last_sync: Math.floor(Date.now() / 1000) };
    sources = [...sources, s];
    return s;
  }
  function calendar(s: CalendarSource, name: string, color: string, more: Partial<Calendar> = {}): Calendar {
    const c: Calendar = { id: id(), source_id: s.id, name, color, visible: true, writable: true, is_default: !calendars.some((x) => x.is_default), schedules: true, ...more };
    if (!c.writable) c.is_default = false;
    calendars = [...calendars, c];
    return c;
  }

  function work(a: Account): void {
    const s = source(a, a.email, 'mail.tidewater.example');
    const own = calendar(s, 'Robin', '#2f7d5b'), press = calendar(s, 'Press schedule', '#a8621b'), rooms = calendar(s, 'Holidays', '#6a5acd', { writable: false });
    const monday = -((new Date().getDay() + 6) % 7);
    put(own.id, fields('Stand-up', at(monday - 28, 9), at(monday - 28, 9, 15), { repeat: every('week', { weekdays: [1, 2, 3, 4, 5] }), reminders: [5] }));
    put(own.id, fields('Editorial meeting', at(monday + 1, 10), at(monday + 1, 11, 30), { location: 'Large meeting room', description: 'Cover, index and what is still missing from the eastern sheets.', repeat: every('week') }), {
      organizer: { name: ME.name, email: ME.work }, attendees: [{ address: { name: ME.name, email: ME.work }, response: 'accepted' }, { address: { name: 'Priya Raman', email: people.priya[1] }, response: 'accepted' }, { address: { name: 'Tobias Lindgren', email: people.tobias[1] }, response: null }],
    });
    put(own.id, fields('Lunch with Ines', at(monday + 2, 12, 30), at(monday + 2, 13, 30), { location: 'Kitchen Nine' }));
    put(own.id, fields('Colour proofs', at(monday + 2, 13), at(monday + 2, 15), { description: 'Sheets 4 to 9.' }));
    put(own.id, fields('Call with the printer', at(monday + 3, 16), at(monday + 3, 16, 45), { url: 'https://meet.example.com/press' }));
    put(own.id, fields('Quiet writing', at(monday + 4, 9, 30), at(monday + 4, 12), { private: true }));
    put(own.id, fields('Survey of the harbour', whole(monday + 8), whole(monday + 10), { all_day: true, reminders: [] }));
    put(own.id, fields('Budget for next year', at(monday + 3, 10), at(monday + 3, 11)), { organizer: { name: 'Dana Whitlock', email: people.dana[1] }, attendees: [{ address: { name: ME.name, email: ME.work }, response: 'tentative' }], my_response: 'tentative' });
    put(press.id, fields('Atlas goes to print', whole(monday + 3), whole(monday + 4), { all_day: true, reminders: [] }));
    put(press.id, fields('Paper delivery', at(monday + 1, 8), at(monday + 1, 9)));
    put(press.id, fields('Night shift', at(monday + 4, 22), at(monday + 5, 6)));
    put(rooms.id, fields('Founders’ day', whole(monday + 4), whole(monday + 4), { all_day: true, reminders: [], busy: false, repeat: every('year') }));
  }
  function home(a: Account): CalendarSource {
    const s = source(a, a.email, `calendar.${a.email.split('@')[1]}`);
    const own = calendar(s, 'Home', '#3a6fb0');
    calendar(s, 'Birthdays', '#b4507a', { writable: false });
    put(own.id, fields('Climbing', at(1, 18), at(1, 20), { location: 'Boulder Barn', repeat: every('week') }));
    return s;
  }

  /** All times of an event that are between two moments. */
  function times(e: Stored, from: number, until: number): [number | null, EventFields][] {
    const f = e.fields;
    const span = f.all_day ? f.end - f.start + DAY : f.end - f.start;
    const seen = (x: EventFields) => (x.all_day ? x.start - DAY / 2 : x.start) < until && (x.all_day ? x.end + DAY * 1.5 : Math.max(x.end, x.start + 1)) > from;
    if (f.repeat.type !== 'rule') return seen(f) ? [[null, f]] : [];
    const r = f.repeat;
    const base = f.all_day ? new Date(f.start * 1000 + new Date(f.start * 1000).getTimezoneOffset() * 60_000) : new Date(f.start * 1000);
    const out: [number, EventFields][] = [];
    const days = r.weekdays.length ? r.weekdays : [base.getDay() || 7];
    let n = 0;
    for (let i = 0; i < 4000; i++) {
      let d: Date;
      const [y, m, day, h, min] = [base.getFullYear(), base.getMonth(), base.getDate(), base.getHours(), base.getMinutes()] as const;
      if (r.every === 'day') d = new Date(y, m, day + i * r.interval, h, min);
      else if (r.every === 'week') {
        d = new Date(y, m, day + i, h, min);
        const week = Math.floor((i + ((base.getDay() + 6) % 7)) / 7);
        if (week % r.interval !== 0 || !days.includes(d.getDay() || 7)) continue;
      } else if (r.every === 'month') {
        d = new Date(y, m + i * r.interval, day, h, min);
        if (r.same_weekday) {
          const nth = Math.ceil(day / 7), first = new Date(y, m + i * r.interval, 1).getDay();
          d = new Date(y, m + i * r.interval, 1 + ((base.getDay() - first + 7) % 7) + (nth - 1) * 7, h, min);
          if (nth === 5 && d.getMonth() !== (((m + i * r.interval) % 12) + 12) % 12) d.setDate(d.getDate() - 7);
        } else if (d.getDate() !== day) continue;
      } else {
        d = new Date(y + i * r.interval, m, day, h, min);
        if (d.getDate() !== day) continue;
      }
      const start = f.all_day ? Date.UTC(d.getFullYear(), d.getMonth(), d.getDate()) / 1000 : Math.floor(d.getTime() / 1000);
      if ((r.count !== null && n >= r.count) || (r.until !== null && start >= r.until + DAY) || start > until + DAY) break;
      n++;
      const own = e.other.get(start);
      if (own === null) continue;
      const one = own ?? { ...f, start, end: start + (f.all_day ? span - DAY : span) };
      if (seen(one)) out.push([start, one]);
    }
    return out;
  }
  const event = (event_id: number): Stored => events.find((e) => e.id === event_id) ?? fail('not_found', 'This event does not exist any more');
  const writable = (calendar_id: number): Calendar => {
    const c = calendars.find((x) => x.id === calendar_id) ?? fail('not_found', 'This calendar does not exist any more');
    return c.writable ? c : fail('permission', 'This calendar can only be read');
  };
  const at_ = (e: Stored, instance: number | null): EventFields => (instance === null ? e.fields : (e.other.get(instance) ?? { ...e.fields, start: instance, end: instance + e.fields.end - e.fields.start }));
  const occurrence = (e: Stored, instance: number | null, f: EventFields): Occurrence => ({
    event_id: e.id, instance, calendar_id: e.calendar_id, title: f.title, location: f.location, start: f.start, end: f.end, all_day: f.all_day, status: e.status, busy: f.busy,
    my_response: e.my_response, invited: e.my_response !== null, state: e.state,
  });
  function changes(work: () => EventRef): { event: EventRef; undo: number } {
    const before = events.map((e) => ({ ...e, other: new Map(e.other) }));
    const ref = work();
    const token = id();
    undo.set(token, () => { events = before; emit({ type: 'events_changed' }); });
    emit({ type: 'events_changed' });
    // A moment later the server has it.
    setTimeout(() => {
      if (!events.some((e) => e.state === 'waiting')) return;
      events = events.map((e) => (e.state === 'waiting' ? { ...e, state: 'synced' } : e));
      emit({ type: 'events_changed' });
    }, 600);
    return { event: ref, undo: token };
  }
  /** The time of the whole series goes along with that of the one that was changed. */
  function all(e: Stored, instance: number | null, f: EventFields): void {
    const old = at_(e, instance);
    const by = f.start - old.start;
    const start = instance === null ? f.start : e.fields.start + by;
    e.fields = { ...f, start, end: start + f.end - f.start };
    if (by !== 0 || f.all_day !== old.all_day) e.other = new Map([...e.other].map(([k, v]) => [k + by, v && { ...v, start: v.start + by, end: v.end + by }]));
    e.state = 'waiting';
  }

  const accessOf = (a: Account): CalendarAccess => {
    const known = found.get(a.id);
    if (known) return known;
    const { sign_in, incoming } = a.config;
    if (sign_in.type === 'oauth') return { type: 'browser', provider: sign_in.provider, available: true };
    if ('server' in incoming && incoming.server.host === 'imap.gmail.com') return { type: 'none', reason: 'Google shows its calendars only to apps that sign in with the browser. This account uses an app password.' };
    return a.email.endsWith('@tidewater.example') || a.email === ME.personal ? { type: 'ready' } : { type: 'unknown' };
  };
  const offerOf = (a: Account): CalendarOffer => ({ account_id: a.id, name: a.email, access: accessOf(a) });
  const account = (account_id: number): Account => host.accounts().find((a) => a.id === account_id) ?? fail('not_found', 'This account does not exist any more');

  const handlers: CalendarHandlers = {
    'calendars.list': () => {
      const accounts = host.accounts();
      const gone = new Set(sources.filter((s) => s.account_id !== null && !accounts.some((a) => a.id === s.account_id)).map((s) => s.id));
      sources = sources.filter((s) => !gone.has(s.id));
      calendars = calendars.filter((c) => !gone.has(c.source_id));
      return { sources, calendars, offers: accounts.filter((a) => !sources.some((s) => s.account_id === a.id)).map(offerOf) };
    },
    'calendars.look': ({ account_id }) => {
      const a = account(account_id);
      if (accessOf(a).type === 'unknown' && !/nothing/.test(a.email)) found.set(a.id, { type: 'elsewhere', host: `cloud.${a.email.split('@')[1]}` });
      return offerOf(a);
    },
    'calendars.oauth_start': () => host.browse(),
    'calendars.connect': ({ account_id, confirmed_host, oauth_flow }) => {
      const a = account(account_id);
      const access = accessOf(a);
      if (access.type === 'elsewhere' && confirmed_host !== access.host) fail('permission', 'The password of this account has not been allowed there');
      if (access.type === 'browser' && !oauth_flow) fail('auth', 'Sign in with the browser first');
      const s = home(a);
      emit({ type: 'calendars_changed' });
      emit({ type: 'events_changed' });
      return s;
    },
    'calendars.add_server': ({ name, url, username, password }) => {
      const hostname = url.replace(/^https?:\/\//, '').split(/[/:]/)[0]!;
      if (/^http:/.test(url)) fail('tls_required', 'The address has to begin with https, or your password could be read on the way');
      if (/nowhere/.test(hostname)) fail('network', `${hostname} could not be found`);
      if (password === 'wrong' || !username) fail('auth', 'The server does not accept this user name and password');
      const s = source(null, name || hostname, hostname);
      const c = calendar(s, 'Allotment', '#5d7d2a');
      put(c.id, fields('Water the beans', at(0, 19), at(0, 19, 30), { repeat: every('day', { interval: 2 }) }));
      emit({ type: 'calendars_changed' });
      emit({ type: 'events_changed' });
      return s;
    },
    'calendars.update_source': ({ source_id, name, password }) => {
      if (password === 'wrong') fail('auth', 'The server does not accept this user name and password');
      sources = sources.map((s) => (s.id === source_id ? { ...s, name: name ?? s.name, error: password ? null : s.error } : s));
      emit({ type: 'calendars_changed' });
      return sources.find((s) => s.id === source_id) ?? fail('not_found', 'It does not exist any more');
    },
    'calendars.disconnect': ({ source_id }) => {
      const gone = new Set(calendars.filter((c) => c.source_id === source_id).map((c) => c.id));
      sources = sources.filter((s) => s.id !== source_id);
      calendars = calendars.filter((c) => !gone.has(c.id));
      events = events.filter((e) => !gone.has(e.calendar_id));
      const next = calendars.find((c) => c.writable);
      if (next && !calendars.some((c) => c.is_default)) calendars = calendars.map((c) => (c === next ? { ...c, is_default: true } : c));
      emit({ type: 'calendars_changed' });
      emit({ type: 'events_changed' });
      return {};
    },
    'calendars.update': ({ calendar_id, name, color, visible, is_default }) => {
      if (is_default) writable(calendar_id);
      calendars = calendars.map((c) => (c.id === calendar_id ? { ...c, name: name ?? c.name, color: color ?? c.color, visible: visible ?? c.visible, is_default: is_default ?? c.is_default } : is_default ? { ...c, is_default: false } : c));
      return calendars.find((c) => c.id === calendar_id) ?? fail('not_found', 'This calendar does not exist any more');
    },
    'calendars.sync_now': () => {
      sources = sources.map((s) => ({ ...s, syncing: true }));
      emit({ type: 'calendars_changed' });
      setTimeout(() => { sources = sources.map((s) => ({ ...s, syncing: false, last_sync: Math.floor(Date.now() / 1000) })); emit({ type: 'calendars_changed' }); }, 500);
      return {};
    },
    'events.list': ({ from, until, search }) => {
      const words = search.toLowerCase().split(/\s+/).filter(Boolean);
      const visible = new Set(calendars.filter((c) => c.visible).map((c) => c.id));
      const out = events.filter((e) => visible.has(e.calendar_id)).flatMap((e) => times(e, from, until).filter(([, f]) => words.every((w) => `${f.title} ${f.location} ${f.description}`.toLowerCase().includes(w))).map(([i, f]) => occurrence(e, i, f)));
      return { events: out.sort((a, b) => a.start - b.start || Number(b.all_day) - Number(a.all_day)), truncated: false };
    },
    'events.get': ({ event_id, instance }) => {
      const e = event(event_id);
      // Without saying which one, it is the first of them.
      const which = instance ?? (e.fields.repeat.type === 'rule' ? e.fields.start : null);
      const can = calendars.find((c) => c.id === e.calendar_id)?.writable ?? false;
      return { event_id, instance: which, calendar_id: e.calendar_id, fields: at_(e, which), status: e.status, organizer: e.organizer, attendees: e.attendees, my_response: e.my_response, can_edit: can && e.my_response === null, can_delete: can, state: e.state, theirs: e.theirs, error: null };
    },
    'events.save': ({ event: ref, calendar_id, fields: f, scope }) => {
      writable(calendar_id);
      if (f.end < f.start) fail('invalid', 'The event ends before it begins');
      return changes(() => {
        if (!ref) return { event_id: put(calendar_id, f, { state: 'waiting' }).id, instance: f.repeat.type === 'rule' ? f.start : null };
        const e = event(ref.event_id);
        if (scope === 'this' && ref.instance !== null) { e.other.set(ref.instance, f); e.state = 'waiting'; return ref; }
        all(e, ref.instance, f);
        e.calendar_id = calendar_id;
        return { event_id: e.id, instance: f.repeat.type === 'rule' ? f.start : null };
      });
    },
    'events.move': ({ event: ref, start, end, all_day, scope }) => {
      const e = event(ref.event_id);
      writable(e.calendar_id);
      return changes(() => {
        const f = { ...at_(e, ref.instance), start, end, all_day };
        if (scope === 'this' && ref.instance !== null) { e.other.set(ref.instance, f); e.state = 'waiting'; return ref; }
        all(e, ref.instance, f);
        return { event_id: e.id, instance: ref.instance === null ? null : f.start };
      });
    },
    'events.delete': ({ event: ref, scope }) => {
      const e = event(ref.event_id);
      writable(e.calendar_id);
      return changes(() => {
        if (scope === 'this' && ref.instance !== null) e.other.set(ref.instance, null);
        else events = events.filter((x) => x !== e);
        return ref;
      });
    },
    'events.undo': ({ undo: token }) => {
      const back = undo.get(token) ?? fail('invalid', 'This can no longer be undone');
      undo.delete(token);
      back();
      return {};
    },
    'events.settle': ({ event_id, keep_mine }) => {
      const e = event(event_id);
      if (e.state === 'conflict') {
        if (!keep_mine && e.theirs) e.fields = e.theirs;
        else if (!keep_mine) events = events.filter((x) => x !== e);
        e.theirs = null;
        e.state = keep_mine ? 'waiting' : 'synced';
      }
      emit({ type: 'events_changed' });
      return {};
    },
  };

  const named = (title: string): Stored => events.find((e) => e.fields.title === title) ?? fail('not_found', title);
  return {
    handlers,
    placeOf: (uid) => { const e = uid === null ? undefined : events.find((x) => x.uid === uid); return e ? { event_id: e.id, instance: null } : null; },
    answered(i, response, calendar_id) {
      const present = events.find((e) => e.uid === i.uid);
      const me = i.attendees.map((a) => (a.address.email === ME.work || a.address.email === ME.personal ? { ...a, response } : a));
      if (present) Object.assign(present, { my_response: response, attendees: me });
      else {
        if (calendar_id === undefined) return;
        put(calendar_id, fields(i.title, i.start, i.end, { all_day: i.all_day, location: i.location ?? '' }), { uid: i.uid, organizer: i.organizer, attendees: me, my_response: response });
      }
      emit({ type: 'events_changed' });
    },
    fill() {
      sources = []; calendars = []; events = [];
      const a = host.accounts().find((x) => x.email === ME.work);
      if (a) work(a);
    },
    conflict(title) {
      const e = named(title);
      e.state = 'conflict';
      e.theirs = { ...e.fields, start: e.fields.start + 3600, end: e.fields.end + 3600, location: 'Room 4' };
      emit({ type: 'events_changed' });
      emit({ type: 'event_conflict', event_id: e.id, title });
    },
    trouble(error) { sources = sources.map((s) => ({ ...s, error })); emit({ type: 'calendars_changed' }); },
    remind(title) { const e = named(title); emit({ type: 'open_event', event: { event_id: e.id, instance: null } }); },
  };
}
