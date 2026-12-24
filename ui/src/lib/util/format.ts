// Dates, sizes and names, formatted the way a mail list needs them.

const cache = new Map<string, Intl.DateTimeFormat>();
let offset = 0;
/** Making one takes long. It stays with the time zone it was made in, and people travel. */
export function fmt(options: Intl.DateTimeFormatOptions): Intl.DateTimeFormat {
  const here = new Date().getTimezoneOffset();
  if (here !== offset) {
    cache.clear();
    offset = here;
  }
  const key = JSON.stringify(options);
  let f = cache.get(key);
  if (!f) cache.set(key, (f = new Intl.DateTimeFormat(undefined, options)));
  return f;
}

const startOfDay = (d: Date) => new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime();

/** Time today, day and month this year, otherwise the full date. */
export function rowDate(ts: number, now = Date.now()): string {
  const d = new Date(ts * 1000);
  const today = new Date(now);
  if (startOfDay(d) === startOfDay(today)) return fmt({ hour: 'numeric', minute: '2-digit' }).format(d);
  if (d.getFullYear() === today.getFullYear()) return fmt({ month: 'short', day: 'numeric' }).format(d);
  return fmt({ year: '2-digit', month: 'numeric', day: 'numeric' }).format(d);
}

export function fullDate(ts: number): string {
  return fmt({ weekday: 'short', year: 'numeric', month: 'short', day: 'numeric', hour: 'numeric', minute: '2-digit' }).format(ts * 1000);
}

/** `Oct 3, 2026` */
export const day = (ts: number): string => fmt({ dateStyle: 'medium' }).format(ts * 1000);
/** The number of a day in the calendar its month is named in. Where that is the Persian one, 16 January is 26 Dey. */
export const dayNumber = (d: Date): string => fmt({ day: 'numeric' }).formatToParts(d).find((p) => p.type === 'day')!.value;
/** `Saturday, October 3, 2026` */
export const longDay = (d: Date, year = true): string => fmt({ weekday: 'long', day: 'numeric', month: 'long', ...(year ? { year: 'numeric' } : {}) }).format(d);

/** `Oct 3, 14:05`, with the year if it is another one. */
export function dateAndTime(ts: number, now = Date.now()): string {
  const d = new Date(ts * 1000);
  const sameYear = d.getFullYear() === new Date(now).getFullYear();
  return fmt({ month: 'short', day: 'numeric', hour: 'numeric', minute: '2-digit', ...(sameYear ? {} : { year: 'numeric' }) }).format(d);
}

const rtf = new Intl.RelativeTimeFormat(undefined, { numeric: 'auto' });
/** Empty for anything older than two weeks: "143 days ago" helps nobody. */
export function relative(ts: number, now = Date.now()): string {
  const s = ts - now / 1000;
  const a = Math.abs(s);
  if (a < 45) return rtf.format(0, 'second');
  if (a < 45 * 60) return rtf.format(Math.round(s / 60), 'minute');
  if (a < 22 * 3600) return rtf.format(Math.round(s / 3600), 'hour');
  if (a < 14 * 86400) return rtf.format(Math.round(s / 86400), 'day');
  return '';
}
/** The same for something that has happened: that was not in the future, also if the clock has been set back since. */
export const ago = (ts: number, now = Date.now()): string => relative(Math.min(ts, now / 1000), now);

export function fileSize(bytes: number): string {
  if (bytes < 1000) return `${bytes} B`;
  const units = ['KB', 'MB', 'GB', 'TB'];
  let v = bytes / 1000;
  let i = 0;
  while (v >= 999.5 && i < units.length - 1) { v /= 1000; i++; }
  return `${v < 10 ? v.toFixed(1) : Math.round(v)} ${units[i]}`;
}

const lf = new Intl.ListFormat('en');
/** `a, b, and c` */
export const listed = (names: readonly string[]): string => lf.format(names);

const nf = new Intl.NumberFormat();
export const count = (n: number): string => nf.format(n);
export const plural = (n: number, one: string, many = `${one}s`): string => `${count(n)} ${n === 1 ? one : many}`;

export function initials(name: string, email: string): string {
  const words = name.replace(/[^\p{L}\p{N}\s]/gu, ' ').trim().split(/\s+/).filter(Boolean);
  const first = words[0] ?? email;
  const last = words.length > 1 ? words[words.length - 1]! : '';
  return ((Array.from(first)[0] ?? '?') + (last ? Array.from(last)[0] : '')).toUpperCase();
}

/** Stable hue for a person, so the same sender always has the same colour. */
export function hue(email: string): number {
  let h = 2166136261;
  for (const c of email.toLowerCase()) h = Math.imul(h ^ c.charCodeAt(0), 16777619);
  return (h >>> 0) % 360;
}
