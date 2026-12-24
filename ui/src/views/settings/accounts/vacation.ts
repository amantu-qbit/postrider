// The first and the last day of an absence, as calendar days, and what they mean.
import type { Vacation } from '$lib/ipc/client';
import { longDay } from '$lib/util/format';

const two = (n: number) => String(n).padStart(2, '0');
/** `2026-12-24`, as date fields want it, in local time. */
export function dayOf(ts: number): string {
  const d = new Date(ts * 1000);
  return `${String(d.getFullYear()).padStart(4, '0')}-${two(d.getMonth() + 1)}-${two(d.getDate())}`;
}
function midnight(day: string, plus = 0): number | null {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(day);
  return m ? new Date(Number(m[1]), Number(m[2]) - 1, Number(m[3]) + plus).getTime() / 1000 : null;
}
export const startOf = (day: string): number | null => midnight(day);
/** The last second of the day: right for a server that thinks in days and for one that thinks in moments. */
export const endOf = (day: string): number | null => { const next = midnight(day, 1); return next === null ? null : next - 1; };
/** Others end an absence at midnight, which is still the evening of the last day. */
export const lastDayOf = (until: number): string => dayOf(until - 1);

/** A first guess at how long someone is away. */
export const weekAfter = (day: string): string => { const then = midnight(day, 7); return then === null ? '' : dayOf(then); };

export interface Dates { first: string; last: string }
export const datesOf = (v: Vacation): Dates => ({ first: v.from === null ? '' : dayOf(v.from), last: v.until === null ? '' : lastDayOf(v.until) });

function say(day: string, now: number): string {
  const d = new Date(startOf(day)! * 1000);
  return longDay(d, d.getFullYear() !== new Date(now).getFullYear());
}

/** When people get a reply, in one sentence. */
export function whenActive(enabled: boolean, { first, last }: Dates, now = Date.now()): string {
  if (!enabled) return 'Off. Nobody gets an automatic reply.';
  const today = dayOf(now / 1000);
  if (last !== '' && last < today) return `Over since the end of ${say(last, now)}. Nobody gets an automatic reply any more.`;
  const from = first === '' || first <= today ? 'On now' : `Starts on ${say(first, now)}`;
  if (last === '') return first > today ? `${from} and goes on until you switch it off.` : `${from}, until you switch it off.`;
  return first > today ? `${from} and ends after ${say(last, now)}.` : `${from}, until the end of ${say(last, now)}.`;
}

export function checkDates({ first, last }: Dates, now = Date.now()): string | null {
  if (last === '') return null;
  if (first !== '' && last < first) return 'The last day is before the first.';
  return last < dayOf(now / 1000) ? 'This day is over.' : null;
}
