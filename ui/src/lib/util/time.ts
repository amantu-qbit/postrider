// Reading times of day the way people type them, and laying out a month.
import { language } from '$lib/i18n/i18n.svelte';
import { fmt } from './format';

/** Many scripts have figures of their own. Unicode has them in tens, from 0 to 9. */
const figure = (c: string): string => {
  let n = 0;
  while (/\p{Nd}/u.test(String.fromCodePoint(c.codePointAt(0)! - n - 1))) n++;
  return String(n % 10);
};

/** `9`, `9:30`, `930`, `9.30 pm`, `21h15`, in the figures of any script: minutes since midnight, or `null`. */
export function parseTime(text: string): number | null {
  const m = /^\s*(\d{1,2})(?:\s*[:.h]\s*(\d{2})|(\d{2}))?\s*h?\s*(a|p)?\.?\s*(?:m\.?)?\s*$/i.exec(text.replace(/\p{Nd}/gu, figure));
  if (!m) return null;
  let hour = Number(m[1]);
  const minute = Number(m[2] ?? m[3] ?? 0);
  const half = m[4]?.toLowerCase();
  if (half) {
    if (hour < 1 || hour > 12) return null;
    hour = (hour % 12) + (half === 'p' ? 12 : 0);
  }
  return hour > 23 || minute > 59 ? null : hour * 60 + minute;
}

const clock = (minutes: number): Date => new Date(2024, 0, 1, Math.floor(minutes / 60), minutes % 60);
export const formatTime = (minutes: number): string => fmt({ hour: 'numeric', minute: '2-digit' }).format(clock(minutes));
/** For a field: as `parseTime` reads it. Greek, Korean and others have words of their own for am and pm. */
export const fieldTime = (minutes: number, twelve = fmt({ hour: 'numeric' }).resolvedOptions().hour12): string =>
  new Intl.DateTimeFormat(twelve ? 'en-US' : 'en-GB', { hour: 'numeric', minute: '2-digit' }).format(clock(minutes));

/** 0 for Sunday, 1 for Monday, as is usual where the user lives. */
export function firstWeekday(locale: string = language.locale): number {
  try {
    const l = new Intl.Locale(locale) as Intl.Locale & { getWeekInfo?: () => { firstDay: number }; weekInfo?: { firstDay: number } };
    return (l.getWeekInfo?.() ?? l.weekInfo)?.firstDay! % 7 || (l.getWeekInfo || l.weekInfo ? 0 : 1);
  } catch {
    return 1;
  }
}

/** Six weeks that contain the month, starting on `first`. */
export function monthGrid(year: number, month: number, first: number): Date[] {
  const lead = (new Date(year, month, 1).getDay() - first + 7) % 7;
  return Array.from({ length: 42 }, (_, i) => new Date(year, month, 1 - lead + i));
}
