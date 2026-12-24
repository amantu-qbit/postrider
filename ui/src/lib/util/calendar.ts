// Days, and where events go on them. Everything here counts in days of the computer's own time zone. What
// lasts whole days has no time zone: it is on the same date everywhere, and the engine writes that as
// midnight UTC of its first and its last day.
import type { Occurrence, RepeatRule } from '$lib/ipc/client';
import { engine } from '$lib/i18n/engine';
import { t } from '$lib/i18n/i18n.svelte';
import { fmt, listed } from './format';

export type Mode = 'day' | 'week' | 'month' | 'agenda';
export const MODES: readonly Mode[] = ['day', 'week', 'month', 'agenda'];
export const DAY = 86400;
/** The agenda shows so many days at a time. */
export const AGENDA_DAYS = 30;

/** `2026-03-01`: a date as it stands in the address of a page and in fields. */
export const dateKey = (d: Date): string => `${String(d.getFullYear()).padStart(4, '0')}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
/** Midnight of a date here, or `null` if there is no such date. */
export function dayOf(key: string): Date | null {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(key);
  if (!m) return null;
  const d = new Date(Number(m[1]), Number(m[2]) - 1, Number(m[3]));
  return Number(m[1]) >= 1900 && dateKey(d) === key ? d : null;
}
export const midnight = (d: Date): Date => new Date(d.getFullYear(), d.getMonth(), d.getDate());
/** Not every day has 24 hours. */
export const addDays = (d: Date, n: number): Date => new Date(d.getFullYear(), d.getMonth(), d.getDate() + n, d.getHours(), d.getMinutes());
export const seconds = (d: Date): number => Math.floor(d.getTime() / 1000);
/** How many days `b` comes after `a`. */
export const daysBetween = (a: Date, b: Date): number => Math.round((Date.UTC(b.getFullYear(), b.getMonth(), b.getDate()) - Date.UTC(a.getFullYear(), a.getMonth(), a.getDate())) / 864e5);

/** The date of a whole day, as midnight here. */
export function fromWholeDay(at: number): Date {
  const d = new Date(at * 1000);
  return new Date(d.getUTCFullYear(), d.getUTCMonth(), d.getUTCDate());
}
export const toWholeDay = (d: Date): number => Date.UTC(d.getFullYear(), d.getMonth(), d.getDate()) / 1000;

export function weekStart(d: Date, first: number): Date {
  return addDays(midnight(d), -((d.getDay() - first + 7) % 7));
}

/** The days that are on the screen. */
export function shownDays(mode: Mode, at: Date, first: number): Date[] {
  const run = (from: Date, n: number) => Array.from({ length: n }, (_, i) => addDays(from, i));
  const day = midnight(at);
  switch (mode) {
    case 'day': return [day];
    case 'week': return run(weekStart(day, first), 7);
    case 'agenda': return run(day, AGENDA_DAYS);
    case 'month': {
      const from = weekStart(new Date(day.getFullYear(), day.getMonth(), 1), first);
      const last = new Date(day.getFullYear(), day.getMonth() + 1, 0);
      return run(from, Math.ceil((daysBetween(from, last) + 1) / 7) * 7);
    }
  }
}

/** One page on or back. The 31st does not lead over a shorter month. */
export function turn(mode: Mode, at: Date, by: 1 | -1): Date {
  switch (mode) {
    case 'day': return addDays(at, by);
    case 'week': return addDays(at, by * 7);
    case 'agenda': return addDays(at, by * AGENDA_DAYS);
    case 'month': {
      const last = new Date(at.getFullYear(), at.getMonth() + by + 1, 0);
      return new Date(last.getFullYear(), last.getMonth(), Math.min(at.getDate(), last.getDate()));
    }
  }
}

const calendar = 'gregory';
/** What the page is called: a day, a month, or the months that a week is in. */
export function pageTitle(mode: Mode, days: readonly Date[], at: Date): string {
  if (mode === 'day') return fmt({ weekday: 'long', day: 'numeric', month: 'long', year: 'numeric', calendar }).format(at);
  if (mode === 'month') return fmt({ month: 'long', year: 'numeric', calendar }).format(at);
  const f = fmt({ ...(mode === 'agenda' ? { day: 'numeric' as const } : {}), month: 'long', year: 'numeric', calendar });
  return f.formatRange(days[0]!, days.at(-1)!);
}

// ── Events on days ──

/** The first and the last day on which it is to be seen. What ends at midnight is not on the day that begins then. */
export function daysOf(o: Pick<Occurrence, 'start' | 'end' | 'all_day'>): [Date, Date] {
  if (o.all_day) return [fromWholeDay(o.start), fromWholeDay(o.end)];
  const from = midnight(new Date(o.start * 1000));
  const to = midnight(new Date((o.end > o.start ? o.end - 1 : o.end) * 1000));
  return [from, to];
}
/** It goes above the hours: it lasts whole days, or at least one from this time to the same on the next. */
export const isLong = (o: Pick<Occurrence, 'start' | 'end' | 'all_day'>): boolean => o.all_day || o.end - o.start >= DAY;

/** What the clock shows, in minutes, on the given day. Where clocks are changed, an hour is missing or is there twice. */
export function minutesOn(day: Date, at: number): number {
  const d = new Date(at * 1000);
  const days = daysBetween(day, d);
  return days < 0 ? 0 : days > 0 ? 24 * 60 : d.getHours() * 60 + d.getMinutes();
}
/** The other way round. */
export const timeOn = (day: Date, minutes: number): number => seconds(new Date(day.getFullYear(), day.getMonth(), day.getDate(), 0, minutes));

export interface Placed<T> { event: T; /** In minutes. */ from: number; to: number; /** Which of so many next to each other. */ column: number; columns: number; /** Free columns to the right of it are its own as well. */ span: number }

/** Lays the events of one day next to each other where they overlap. An event is at least as high as a line of text. */
export function arrange<T extends Pick<Occurrence, 'start' | 'end'>>(day: Date, events: readonly T[], least = 25): Placed<T>[] {
  const all = events.map((event): Placed<T> => {
    const from = Math.min(minutesOn(day, event.start), 24 * 60 - least);
    return { event, from, to: Math.max(minutesOn(day, event.end), from + least), column: 0, columns: 1, span: 1 };
  }).sort((a, b) => a.from - b.from || b.to - a.to);
  let group: Placed<T>[] = [];
  let ends: number[] = [];
  const close = () => {
    for (const p of group) {
      p.columns = ends.length;
      const right = group.filter((q) => q.column > p.column && q.from < p.to && p.from < q.to).map((q) => q.column);
      p.span = Math.min(ends.length, ...right) - p.column;
    }
    group = [];
    ends = [];
  };
  for (const p of all) {
    if (group.length > 0 && ends.every((e) => e <= p.from)) close();
    const free = ends.findIndex((e) => e <= p.from);
    p.column = free < 0 ? ends.length : free;
    ends[p.column] = p.to;
    group.push(p);
  }
  close();
  return all;
}

export interface Bar<T> { event: T; /** The first of these days, and how many of them. */ from: number; days: number; lane: number; /** It has begun before, or goes on after them. */ before: boolean; after: boolean }

/** Lays events over a row of days, such as a week. The longest come first, and each keeps its line. */
export function lanes<T extends Pick<Occurrence, 'start' | 'end' | 'all_day'>>(days: readonly Date[], events: readonly T[]): Bar<T>[] {
  const first = days[0]!, n = days.length;
  const bars: Bar<T>[] = [];
  for (const event of events) {
    const [a, b] = daysOf(event).map((d) => daysBetween(first, d)) as [number, number];
    if (b < 0 || a >= n) continue;
    const from = Math.max(0, a);
    bars.push({ event, from, days: Math.min(n - 1, b) - from + 1, lane: 0, before: a < 0, after: b >= n });
  }
  bars.sort((a, b) => a.from - b.from || Number(isLong(b.event)) - Number(isLong(a.event)) || b.days - a.days || a.event.start - b.event.start);
  const taken: boolean[][] = [];
  for (const bar of bars) {
    const own = Array.from({ length: bar.days }, (_, i) => bar.from + i);
    while (own.some((d) => taken[bar.lane]?.[d])) bar.lane++;
    const lane = (taken[bar.lane] ??= []);
    for (const d of own) lane[d] = true;
  }
  return bars;
}
/** How many bars are not shown on each day if there is room for `room` lines, and one of them says so. */
export function hidden(bars: readonly Bar<unknown>[], days: number, room: number): number[] {
  return Array.from({ length: days }, (_, d) => {
    const here = bars.filter((b) => b.from <= d && d < b.from + b.days);
    return here.some((b) => b.lane >= room) ? here.filter((b) => b.lane >= room - 1).length : 0;
  });
}

// ── Words ──

const clock = () => fmt({ hour: 'numeric', minute: '2-digit' });
export const timeText = (at: number): string => clock().format(at * 1000);
/** `9:00 – 10:30`, the way it is written where the user lives. Without the days, which are said by where it stands. */
export function span(o: Pick<Occurrence, 'start' | 'end'>): string {
  if (o.end <= o.start) return timeText(o.start);
  // Over midnight, Intl would write out both dates.
  return daysBetween(new Date(o.start * 1000), new Date(o.end * 1000)) === 0 ? clock().formatRange(o.start * 1000, o.end * 1000) : `${timeText(o.start)} – ${timeText(o.end)}`;
}

/** All that has to be said about when it is. */
export function whenText(o: Pick<Occurrence, 'start' | 'end' | 'all_day'>, now = new Date()): string {
  const [a, b] = daysOf(o);
  const year = a.getFullYear() !== now.getFullYear() || b.getFullYear() !== now.getFullYear() ? ({ year: 'numeric' } as const) : {};
  const day = { weekday: 'long', day: 'numeric', month: 'long', ...year } as const;
  if (o.all_day) return daysBetween(a, b) === 0 ? fmt(day).format(a) : fmt(day).formatRange(a, b);
  if (o.end <= o.start) return fmt({ ...day, hour: 'numeric', minute: '2-digit' }).format(o.start * 1000);
  return fmt({ ...day, hour: 'numeric', minute: '2-digit' }).formatRange(o.start * 1000, o.end * 1000);
}

/** `Tuesday`, with 1 for Monday to 7 for Sunday. */
export const weekdayName = (n: number, style: 'long' | 'short' | 'narrow' = 'long'): string => fmt({ weekday: style }).format(new Date(2024, 0, n));
/** 1 for Monday to 7 for Sunday, as in the rules. */
export const weekdayOf = (d: Date): number => d.getDay() || 7;

const english = new Intl.DateTimeFormat('en', { weekday: 'long' });
/** `the third Tuesday`, as the engine says it, too. The fifth one is always taken for the last. */
export const whichDay = (d: Date): string => engine(`the ${['first', 'second', 'third', 'fourth'][Math.ceil(d.getDate() / 7) - 1] ?? 'last'} ${english.format(d)}`);

/** A rule in words, for an event that begins on `start`. */
export function repeatText(r: RepeatRule, start: Date): string {
  const text = often(r, start);
  if (r.until !== null) return t('calendar.repeatsUntil', { repeats: text, date: fmt({ dateStyle: 'medium' }).format(fromWholeDay(r.until)) });
  return r.count === null ? text : t('calendar.repeatsTimes', { repeats: text, count: r.count });
}
function often(r: RepeatRule, start: Date): string {
  const count = r.interval;
  if (r.every === 'day') return t('calendar.everyDay', { count });
  if (r.every === 'year') return t('calendar.everyYear', { count });
  if (r.every === 'month') return r.same_weekday ? t('calendar.everyMonthOnWhich', { count, which: whichDay(start) }) : t('calendar.everyMonthOnDay', { count, day: start.getDate() });
  const days = [...new Set(r.weekdays)].sort();
  if (count === 1 && days.join() === '1,2,3,4,5') return t('calendar.everyWeekday');
  return t('calendar.everyWeekOn', { count, days: listed((days.length ? days : [weekdayOf(start)]).map((d) => weekdayName(d))) });
}

const UNITS = [[10080, 'calendar.weeksBefore', 'calendar.weeksAfter'], [1440, 'calendar.daysBefore', 'calendar.daysAfter'], [60, 'calendar.hoursBefore', 'calendar.hoursAfter'], [1, 'calendar.minutesBefore', 'calendar.minutesAfter']] as const;
/** Minutes before the beginning. */
export function reminderText(minutes: number): string {
  if (minutes === 0) return t('calendar.whenItBegins');
  const n = Math.abs(minutes);
  const [size, before, after] = UNITS.find(([size]) => n % size === 0)!;
  return t(minutes > 0 ? before : after, { count: n / size });
}

// ── Other time zones ──

export const here = (): string => new Intl.DateTimeFormat().resolvedOptions().timeZone;
export const isZone = (zone: string): boolean => {
  try { return !!new Intl.DateTimeFormat('en', { timeZone: zone }); } catch { return false; }
};
/** What the clock and the calendar on the wall show there. */
export function wallIn(at: number, zone: string): { date: string; minutes: number } {
  const parts = new Intl.DateTimeFormat('en-GB', { timeZone: zone, calendar, numberingSystem: 'latn', year: 'numeric', month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit', hourCycle: 'h23' }).formatToParts(at * 1000);
  const of = (type: string) => parts.find((p) => p.type === type)?.value ?? '0';
  return { date: `${of('year').padStart(4, '0')}-${of('month')}-${of('day')}`, minutes: Number(of('hour')) * 60 + Number(of('minute')) };
}
/** When a clock there shows this. A time that is left out when clocks are changed is taken for the one after it, as here. */
export function fromWall(date: string, minutes: number, zone: string): number {
  const asUtc = (w: { date: string; minutes: number }) => Date.parse(`${w.date}T00:00:00Z`) / 1000 + w.minutes * 60;
  const wanted = asUtc({ date, minutes });
  const offset = (at: number) => asUtc(wallIn(at, zone)) - at;
  const early = wanted - offset(wanted - DAY), late = wanted - offset(wanted + DAY);
  const fits = [early, late].filter((at) => asUtc(wallIn(at, zone)) === wanted);
  return fits.length ? Math.min(...fits) : Math.max(early, late);
}
