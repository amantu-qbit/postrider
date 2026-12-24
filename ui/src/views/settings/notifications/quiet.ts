// The part of the day without notifications. The engine has it in minutes since midnight, local time.
import { formatTime, parseTime } from '$lib/util/time';

/** For a field of the type `time`, which wants `07:05` in every language. */
export const toField = (minutes: number): string => [Math.floor(minutes / 60), minutes % 60].map((n) => String(n).padStart(2, '0')).join(':');
/** `null` while the field is not complete. */
export const fromField = (text: string): number | null => parseTime(text.slice(0, 5));

export function isQuiet(from: number, until: number, now: Date): boolean {
  const at = now.getHours() * 60 + now.getMinutes();
  return from < until ? at >= from && at < until : from > until && (at >= from || at < until);
}

/** What will happen, in a sentence or two. */
export function quietInWords(from: number, until: number, now: Date): string {
  const end = formatTime(until);
  return `Every day from ${formatTime(from)} until ${end}${from > until ? ' the next day' : ''} there are no notifications and no sounds. Mail still arrives.${isQuiet(from, until, now) ? ` It is quiet now, until ${end}.` : ''}`;
}
