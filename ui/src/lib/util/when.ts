// Saying in words which time a search is about.
import { fmt } from './format';
import type { Fields } from './query';

export type When = Pick<Fields, 'within' | 'older' | 'after' | 'before'>;
export const anyTime: When = { within: '', older: '', after: '', before: '' };

/** What is offered without a calendar. "Last week" would be the one before this one. */
export const spans: readonly { label: string; when: When }[] = [
  { label: 'Any time', when: anyTime },
  { label: 'Past day', when: { ...anyTime, within: '1d' } },
  { label: 'Past week', when: { ...anyTime, within: '7d' } },
  { label: 'Past month', when: { ...anyTime, within: '1m' } },
  { label: 'Past six months', when: { ...anyTime, within: '6m' } },
  { label: 'Past year', when: { ...anyTime, within: '1y' } },
  { label: 'Older than a year', when: { ...anyTime, older: '1y' } },
];

export const same = (a: When, b: When): boolean => a.within === b.within && a.older === b.older && a.after === b.after && a.before === b.before;

const units: Record<string, string> = { d: 'day', w: 'week', m: 'month', y: 'year' };
/** `Past 3 weeks`, `Older than a month`. */
function span(value: string, first: string, one: string): string {
  const n = parseInt(value, 10);
  const unit = units[value.at(-1)!] ?? value;
  return n === 1 ? `${first} ${one}${unit}` : `${first} ${n} ${unit}s`;
}

/** The day it says, wherever the user lives. */
const local = (day: string): Date => new Date(`${day}T00:00:00`);

/** `Past week`, `1–5 Dec 2026`, `Since 1 Dec 2026`. */
export function describeWhen(w: When): string {
  const known = spans.find((s) => same(s.when, w));
  if (known) return known.label;
  const days = fmt({ dateStyle: 'medium' });
  const said = [w.within && span(w.within, 'Past', ''), w.older && span(w.older, 'Older than', 'a ')];
  if (w.after && w.before && w.after <= w.before) said.push(w.after === w.before ? days.format(local(w.after)) : days.formatRange(local(w.after), local(w.before)));
  else said.push(w.after && `Since ${days.format(local(w.after))}`, w.before && `Until ${days.format(local(w.before))}`);
  return said.filter(Boolean).join(', ');
}
