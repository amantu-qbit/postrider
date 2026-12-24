// The calendar: what is shown, and what is done with it. Loaded with the first look at it.
import { t } from '$lib/i18n/i18n.svelte';
import { rpc, RpcError, type Calendar, type Calendars, type EventFields, type EventPage, type EventRef, type EventScope, type Occurrence } from '$lib/ipc/client';
import type { Anchor } from '$lib/components/Popover.svelte';
import { addDays, DAY, here, seconds, shownDays, turn, type Mode } from '$lib/util/calendar';
import { firstWeekday } from '$lib/util/time';
import { app } from './app.svelte';
import { attempt, dialogs } from './ui.svelte';
import { offerUndo } from './undo';

/** What is being entered. `event`: `null` for a new one. `series`: it repeats. */
export interface Editing { event: EventRef | null; calendar_id: number; fields: EventFields; series: boolean }
/** A time that has been pointed at. As in `Occurrence`. */
export type Slot = Pick<Occurrence, 'start' | 'end' | 'all_day'>;
const NOTHING: EventPage = { events: [], truncated: false };

/** The scope that is meant, or `null` if nothing is to be done after all. */
export type AskScope = (title: string, confirm: string, danger?: boolean) => Promise<EventScope | null>;

export const refOf = (o: Pick<Occurrence, 'event_id' | 'instance'>): EventRef => ({ event_id: o.event_id, instance: o.instance });
export const keyOf = (o: Pick<Occurrence, 'event_id' | 'instance'>): string => `${o.event_id}/${o.instance ?? ''}`;
/** The user can give it another time by dragging it. */
export const movable = (o: Occurrence): boolean => !o.invited && o.state !== 'conflict' && !!cal.calendar(o.calendar_id)?.writable;

export class CalendarState {
  info = $state.raw<Calendars | null>(null);
  infoError = $state.raw<RpcError | null>(null);
  page = $state.raw<EventPage>(NOTHING);
  error = $state.raw<RpcError | null>(null);
  /** The first answer for these days is still to come. */
  loading = $state(true);
  search = $state('');

  /** What lies on top of the page. */
  creating = $state.raw<{ slot: Slot; anchor: Anchor } | null>(null);
  looking = $state.raw<{ event: EventRef; anchor: Anchor } | null>(null);
  editing = $state.raw<Editing | null>(null);
  asking = $state.raw<{ title: string; confirm: string; danger: boolean; resolve: (scope: EventScope | null) => void } | null>(null);
  /** `null`: another server. A number: that of an account. */
  connecting = $state.raw<{ account_id: number | null } | null>(null);
  /** While an event is dragged it is already shown where it would go. */
  moved = $state.raw<{ key: string; slot: Slot } | null>(null);

  readonly first = $derived.by(() => {
    const own = { system: null, monday: 1, saturday: 6, sunday: 0 }[app.settings.week_start ?? 'system'];
    return own ?? firstWeekday();
  });
  readonly #byId = $derived(new Map((this.info?.calendars ?? []).map((c) => [c.id, c])));
  calendar(id: number): Calendar | undefined { return this.#byId.get(id); }
  readonly writable = $derived((this.info?.calendars ?? []).filter((c) => c.writable));
  readonly standard = $derived(this.writable.find((c) => c.is_default) ?? this.writable[0] ?? null);
  /** Of the visible calendars, and where they are being dragged to. */
  readonly events = $derived.by(() => {
    const { moved } = this;
    const seen = this.page.events.filter((o) => this.#byId.get(o.calendar_id)?.visible !== false);
    return moved ? seen.map((o) => (keyOf(o) === moved.key ? { ...o, ...moved.slot } : o)) : seen;
  });
  color(o: Pick<Occurrence, 'calendar_id'>): string { return this.#byId.get(o.calendar_id)?.color ?? 'var(--accent)'; }

  #infoAsked = 0;
  loadInfo = async (): Promise<void> => {
    const mine = ++this.#infoAsked;
    try {
      const info = await rpc('calendars.list', {});
      if (mine === this.#infoAsked) { this.info = info; this.infoError = null; }
    } catch (e) {
      if (mine === this.#infoAsked) this.infoError = RpcError.from(e);
    }
  };

  #range: { from: number; until: number } | null = null;
  #asked = 0;
  /** The page before and the one after come along, so that turning to them takes no time. */
  show(mode: Mode, at: Date): void {
    const before = shownDays(mode, turn(mode, at, -1), this.first)[0]!;
    const after = shownDays(mode, turn(mode, at, 1), this.first).at(-1)!;
    const now = shownDays(mode, at, this.first);
    const covered = this.#range !== null && this.#range.from <= seconds(now[0]!) && seconds(addDays(now.at(-1)!, 1)) <= this.#range.until;
    if (!covered) this.loading = true;
    this.#range = { from: seconds(before), until: seconds(addDays(after, 1)) };
    void this.load();
  }
  load = async (): Promise<void> => {
    const range = this.#range;
    if (!range) return;
    const mine = ++this.#asked;
    try {
      const page = await rpc('events.list', { ...range, search: this.search.trim() });
      if (mine !== this.#asked) return;
      this.page = page;
      this.error = null;
    } catch (e) {
      if (mine === this.#asked) this.error = RpcError.from(e);
    }
    if (mine === this.#asked) this.loading = false;
  };
  /** The store is locked: nothing of it stays here. */
  forget(): void {
    this.#asked++;
    this.#infoAsked++;
    this.#range = null;
    this.info = this.infoError = this.error = this.creating = this.looking = this.editing = this.connecting = this.moved = null;
    this.page = NOTHING;
    this.search = '';
    this.asking?.resolve(null);
  }

  #closed = 0;
  /** What was on top of the page is closed. The click that did it means nothing else. */
  close(): void {
    this.creating = this.looking = null;
    this.#closed = performance.now();
  }
  justClosed = (within = 60): boolean => performance.now() - this.#closed < within;

  // ── Doing ──

  /** What goes wrong is said, and what is shown is what there is. */
  start(work: Promise<unknown>): void {
    attempt(work.catch(async (e: unknown) => { await this.load(); throw e; }));
  }

  fields(slot: Slot, title = ''): EventFields {
    const reminder = app.settings.default_reminder;
    return {
      ...slot, title, location: '', description: '', url: '', zone: slot.all_day ? null : here(), repeat: { type: 'never' },
      // An hour before midnight helps nobody. A reminder for a whole day is only set by hand.
      reminders: reminder === null || slot.all_day ? [] : [reminder], busy: !slot.all_day, private: false,
    };
  }
  /** The next full hour on that day, for an hour. */
  slotOn(day: Date): Slot {
    const now = new Date();
    const today = day.toDateString() === now.toDateString();
    const start = new Date(day.getFullYear(), day.getMonth(), day.getDate(), today ? now.getHours() + 1 : 9);
    return { start: seconds(start), end: seconds(start) + 3600, all_day: false };
  }
  /** Says so if there is no calendar for it. */
  canCreate(): boolean {
    if (this.standard) return true;
    if (this.info?.calendars.length) void dialogs.tell(t('calendar.noCalendarForNewEvents'), t('calendar.theCalendarsCanOnlyBeRead'));
    else this.connecting = { account_id: this.info?.offers.find((o) => o.access.type !== 'none')?.account_id ?? null };
    return false;
  }
  /** The form with everything in it. */
  create(slot: Slot, title = '', calendar_id = this.standard?.id): void {
    this.creating = null;
    if (this.canCreate() && calendar_id !== undefined) this.editing = { event: null, calendar_id, fields: this.fields(slot, title), series: false };
  }
  askScope: AskScope = (title, confirm, danger = false) => {
    this.asking?.resolve(null);
    return new Promise((resolve) => {
      this.asking = { title, confirm, danger, resolve: (scope) => { this.asking = null; resolve(scope); } };
    });
  };

  async #undoable(work: Promise<{ undo: number | null }>, text: string, undone: string): Promise<void> {
    let token: number | null = null;
    const done = work.then((r) => (token = r.undo));
    await offerUndo(done, text, async () => { if (token !== null) await rpc('events.undo', { undo: token }); }, undone);
    await this.load();
  }
  async save(e: Pick<Editing, 'event' | 'calendar_id' | 'fields'> & { was?: EventFields }, scope: EventScope): Promise<void> {
    await this.#undoable(rpc('events.save', { ...e, scope }), e.event ? t('calendar.eventChanged') : t('calendar.eventCreated'), e.event ? t('calendar.asItWasBefore') : t('calendar.goneAgain'));
  }
  async move(o: Occurrence, slot: Slot): Promise<void> {
    if (slot.start === o.start && slot.end === o.end && slot.all_day === o.all_day) return;
    this.moved = { key: keyOf(o), slot };
    try {
      const scope = o.instance === null ? 'all' : await this.askScope(t('calendar.moveARepeatingEvent'), t('calendar.move'));
      if (scope) await this.#undoable(rpc('events.move', { event: refOf(o), ...slot, scope }), t('calendar.eventMoved'), t('calendar.whereItWasBefore'));
    } finally {
      this.moved = null;
    }
  }
  async remove(event: EventRef): Promise<void> {
    const scope = event.instance === null ? 'all' : await this.askScope(t('calendar.deleteARepeatingEvent'), t('common.delete'), true);
    if (scope) await this.#undoable(rpc('events.delete', { event, scope }), scope === 'all' && event.instance !== null ? t('calendar.allEventsDeleted') : t('calendar.eventDeleted'), t('calendar.eventIsBack'));
  }
  async change(c: Calendar, patch: { name?: string; color?: string; visible?: boolean; is_default?: boolean }): Promise<void> {
    const before = this.info;
    if (before) this.info = { ...before, calendars: before.calendars.map((x) => (x.id === c.id ? { ...x, ...patch } : patch.is_default ? { ...x, is_default: false } : x)) };
    try {
      await rpc('calendars.update', { calendar_id: c.id, name: null, color: null, visible: null, is_default: null, ...patch });
      await Promise.all([this.loadInfo(), patch.visible === undefined ? null : this.load()]);
    } catch (e) {
      await this.loadInfo();
      throw e;
    }
  }
}
export const cal = new CalendarState();

/** By dragging, an event goes on beginning at the same time of day, also where clocks are changed in between. */
export function shift(o: Slot, days: number): Slot {
  if (o.all_day) return { ...o, start: o.start + days * DAY, end: o.end + days * DAY };
  const by = (at: number) => { const d = new Date(at * 1000); return seconds(new Date(d.getFullYear(), d.getMonth(), d.getDate() + days, d.getHours(), d.getMinutes(), d.getSeconds())); };
  const start = by(o.start);
  return { ...o, start, end: start + (o.end - o.start) };
}
