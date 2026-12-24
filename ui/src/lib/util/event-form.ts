// The form for an event: what stands in its fields, and what comes of it.
import { t } from '$lib/i18n/i18n.svelte';
import type { EventFields, Repeat, RepeatUnit } from '$lib/ipc/client';
import { addDays, dateKey, dayOf, daysBetween, fromWall, fromWholeDay, here, toWholeDay, wallIn, weekdayOf } from './calendar';
import { completeUrl } from './url';

export interface EventForm {
  title: string; location: string; description: string; url: string;
  all_day: boolean;
  /** As fields for dates and times have them: `2026-03-01` and `09:30`. The end of whole days is the last of them. */
  from: string; from_time: string; to: string; to_time: string;
  /** Empty: wherever the user is. */
  zone: string;
  /** `other`: a rule that cannot be shown here. It stays as it is. */
  repeat: RepeatUnit | 'never' | 'other';
  interval: string;
  /** Without the one of the beginning, which always counts. */
  weekdays: number[];
  same_weekday: boolean;
  ends: 'never' | 'until' | 'count';
  until: string; count: string;
  reminders: number[]; busy: boolean; private: boolean;
}
export type EventErrors = Partial<Record<'from' | 'from_time' | 'to' | 'to_time' | 'zone' | 'interval' | 'until' | 'count' | 'url', string>>;

const clock = (minutes: number): string => `${String(Math.floor(minutes / 60)).padStart(2, '0')}:${String(minutes % 60).padStart(2, '0')}`;
export function minutesOf(time: string): number | null {
  const m = /^(\d{2}):(\d{2})(?::\d{2})?$/.exec(time);
  return m && Number(m[1]) < 24 && Number(m[2]) < 60 ? Number(m[1]) * 60 + Number(m[2]) : null;
}

export function toForm(f: EventFields): EventForm {
  const zone = f.zone && f.zone !== here() ? f.zone : f.zone === null && !f.all_day ? '' : here();
  const wall = (at: number) => { const w = wallIn(at, zone || here()); return [w.date, clock(w.minutes)] as const; };
  const [from, from_time] = f.all_day ? [dateKey(fromWholeDay(f.start)), '09:00'] : wall(f.start);
  const [to, to_time] = f.all_day ? [dateKey(fromWholeDay(f.end)), '10:00'] : wall(f.end);
  const rule = f.repeat.type === 'rule' ? f.repeat : null;
  const own = weekdayOf(dayOf(from) ?? new Date());
  return {
    title: f.title, location: f.location, description: f.description, url: f.url, all_day: f.all_day, from, from_time, to, to_time, zone,
    repeat: rule ? rule.every : f.repeat.type === 'other' ? 'other' : 'never',
    interval: String(rule?.interval ?? 1), weekdays: (rule?.weekdays ?? []).filter((d) => d !== own), same_weekday: rule?.same_weekday ?? false,
    ends: rule?.until != null ? 'until' : rule?.count != null ? 'count' : 'never',
    until: dateKey(rule?.until != null ? fromWholeDay(rule.until) : addDays(dayOf(from) ?? new Date(), 90)), count: String(rule?.count ?? 10),
    reminders: [...f.reminders], busy: f.busy, private: f.private,
  };
}

/** The end goes with the beginning, so that the event lasts as long as before. */
export function moveStart(f: EventForm, change: Partial<Pick<EventForm, 'from' | 'from_time'>>): EventForm {
  const next = { ...f, ...change };
  const [a, b, c] = [dayOf(f.from), dayOf(f.to), dayOf(next.from)];
  if (!a || !b || !c) return next;
  if (f.all_day) return { ...next, to: dateKey(addDays(c, daysBetween(a, b))) };
  const [s, e, n] = [minutesOf(f.from_time), minutesOf(f.to_time), minutesOf(next.from_time)];
  if (s === null || e === null || n === null) return next;
  const end = n + daysBetween(a, b) * 1440 + e - s;
  return { ...next, to: dateKey(addDays(c, Math.floor(end / 1440))), to_time: clock(((end % 1440) + 1440) % 1440) };
}

const number = (text: string, most: number): number | null => (/^\d+$/.test(text.trim()) && Number(text) >= 1 && Number(text) <= most ? Number(text) : null);

/** `was`: what it was before, for what the form does not show. */
export function fromForm(f: EventForm, was: Repeat): { fields: EventFields | null; errors: EventErrors } {
  const errors: EventErrors = {};
  const [a, b] = [dayOf(f.from), dayOf(f.to)];
  if (!a) errors.from = t('calendar.enterADate');
  if (!b) errors.to = t('calendar.enterADate');
  let start = 0, end = 0;
  if (f.all_day) {
    if (a && b) [start, end] = [toWholeDay(a), toWholeDay(b)];
  } else {
    const [s, e] = [minutesOf(f.from_time), minutesOf(f.to_time)];
    if (s === null) errors.from_time = t('calendar.enterATime');
    if (e === null) errors.to_time = t('calendar.enterATime');
    if (a && b && s !== null && e !== null) {
      const zone = f.zone || here();
      [start, end] = [fromWall(f.from, s, zone), fromWall(f.to, e, zone)];
    }
  }
  if (!Object.keys(errors).length && end < start) errors[f.all_day || f.to < f.from ? 'to' : 'to_time'] = t('calendar.itEndsBeforeItBegins');
  const url = f.url.trim() === '' ? '' : completeUrl(f.url);
  if (url === null || (url && !/^https?:/i.test(url))) errors.url = t('calendar.notTheAddressOfAWebPage');
  let repeat: Repeat = { type: 'never' };
  if (f.repeat === 'other') repeat = was;
  else if (f.repeat !== 'never') {
    const interval = number(f.interval, 999);
    if (interval === null) errors.interval = t('calendar.enterANumberTo', { most: 999 });
    const last = f.ends === 'until' ? dayOf(f.until) : null;
    if (f.ends === 'until' && !last) errors.until = t('calendar.enterADate');
    else if (last && a && last < a) errors.until = t('calendar.itEndsBeforeItBegins');
    const count = f.ends === 'count' ? number(f.count, 9999) : null;
    if (f.ends === 'count' && count === null) errors.count = t('calendar.enterANumberTo', { most: String(9999) });
    const own = weekdayOf(a ?? new Date());
    const weekdays = f.repeat === 'week' && f.weekdays.some((d) => d !== own) ? [...new Set([own, ...f.weekdays])].sort() : [];
    repeat = { type: 'rule', every: f.repeat, interval: interval ?? 1, weekdays, same_weekday: f.repeat === 'month' && f.same_weekday, until: last ? toWholeDay(last) : null, count };
  }
  if (Object.keys(errors).length) return { fields: null, errors };
  return {
    errors,
    fields: {
      title: f.title.trim(), location: f.location.trim(), description: f.description.replace(/\s+$/, ''), url: url ?? '', start, end, all_day: f.all_day,
      zone: f.all_day ? null : f.zone || null, repeat, reminders: [...new Set(f.reminders)].sort((x, y) => x - y), busy: f.busy, private: f.private,
    },
  };
}

/** Whether two rules are the same one, however their parts are ordered. The one of the beginning can be left out of the weekdays. */
export function sameRepeat(a: Repeat, b: Repeat, own: number): boolean {
  if (a.type !== 'rule' || b.type !== 'rule') return a.type === b.type && (a.type !== 'other' || b.type !== 'other' || a.text === b.text);
  const days = (r: typeof a) => (r.every === 'week' ? [...new Set(r.weekdays.length ? r.weekdays : [own])].sort().join() : '');
  return a.every === b.every && a.interval === b.interval && a.same_weekday === b.same_weekday && a.until === b.until && a.count === b.count && days(a) === days(b);
}
