// Saying in words which time a search is about.
import { t } from '$lib/i18n/i18n.svelte';
import { commas, fmt } from './format';
import type { Fields } from './query';

export type When = Pick<Fields, 'within' | 'older' | 'after' | 'before'>;
export const anyTime: When = { within: '', older: '', after: '', before: '' };

/** What is offered without a calendar. "Last week" would be the one before this one. */
export const spans: readonly { label: string; when: When }[] = [
  { get label() { return t('search.anyTime'); }, when: anyTime },
  { get label() { return t('search.pastDay'); }, when: { ...anyTime, within: '1d' } },
  { get label() { return t('search.pastWeek'); }, when: { ...anyTime, within: '7d' } },
  { get label() { return t('search.pastMonth'); }, when: { ...anyTime, within: '1m' } },
  { get label() { return t('search.pastSixMonths'); }, when: { ...anyTime, within: '6m' } },
  { get label() { return t('search.pastYear'); }, when: { ...anyTime, within: '1y' } },
  { get label() { return t('search.olderThanAYear'); }, when: { ...anyTime, older: '1y' } },
];

export const same = (a: When, b: When): boolean => a.within === b.within && a.older === b.older && a.after === b.after && a.before === b.before;

/** `Past 3 weeks`, `Older than a month`. */
const past = (value: string): string => {
  const count = parseInt(value, 10);
  switch (value.at(-1)) {
    case 'd': return t('search.pastCountDays', { count });
    case 'w': return t('search.pastCountWeeks', { count });
    case 'm': return t('search.pastCountMonths', { count });
    case 'y': return t('search.pastCountYears', { count });
    default: return value;
  }
};
const older = (value: string): string => {
  const count = parseInt(value, 10);
  switch (value.at(-1)) {
    case 'd': return t('search.olderThanCountDays', { count });
    case 'w': return t('search.olderThanCountWeeks', { count });
    case 'm': return t('search.olderThanCountMonths', { count });
    case 'y': return t('search.olderThanCountYears', { count });
    default: return value;
  }
};

/** The day it says, wherever the user lives. */
const local = (day: string): Date => new Date(`${day}T00:00:00`);

/** `Past week`, `1–5 Dec 2026`, `Since 1 Dec 2026`. */
export function describeWhen(w: When): string {
  const known = spans.find((s) => same(s.when, w));
  if (known) return known.label;
  const days = fmt({ dateStyle: 'medium' });
  const said = [w.within && past(w.within), w.older && older(w.older)];
  if (w.after && w.before && w.after <= w.before) said.push(w.after === w.before ? days.format(local(w.after)) : days.formatRange(local(w.after), local(w.before)));
  else said.push(w.after && t('search.sinceDate', { date: days.format(local(w.after)) }), w.before && t('search.untilDate', { date: days.format(local(w.before)) }));
  return commas(said.filter((x): x is string => !!x));
}
