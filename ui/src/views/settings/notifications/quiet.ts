// The part of the day without notifications. The engine has it in minutes since midnight, local time.
import { sentences } from '$lib/util/format';
import { t } from '$lib/i18n/i18n.svelte';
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
  const times = { from: formatTime(from), until: end };
  return sentences(
    from > until ? t('notifications.everyDayFromFromUntilUntil', times)
      : t('notifications.everyDayFromFromUntilUntil2', times),
    isQuiet(from, until, now) && t('notifications.itIsQuietNowUntilUntil', { until: end }));
}
