// A filter in plain words, and in the shape its form needs.
import { commas } from './format';
import { t } from '$lib/i18n/i18n.svelte';
import type { Category, RuleAction } from '$lib/ipc/api.gen';
import { categoryName } from '$lib/state/nav';
import { build, noFields, parse, type Fields } from './query';

/** The query for the filter form. Terms the form has no field for stay visible among the words. */
export function filterFields(query: string): Fields {
  const { within, older, after, before, where, unread, starred, ...f } = parse(query);
  const rest = build({ ...noFields, within, older, after, before, where, unread, starred });
  return { ...noFields, ...f, words: [f.words, rest].filter(Boolean).join(' ') };
}

/** What a query asks for, one part per condition, or `null` if it says more than plain words can. */
export function conditions(query: string): string[] | null {
  const f = filterFields(query);
  if (/[(){}:]|\bOR\b/.test(`${f.words} ${f.without}`)) return null;
  const said = (s: string) => s.split(' OR ').map((x) => x.replaceAll('"', '')).reduce((a, b) => t('filters.aOrB', { a, b }));
  const listed = (s: string) => commas((s.match(/"[^"]*"|\S+/g) ?? []).map((w) => t('filters.quoted', { word: w.replaceAll('"', '') })));
  return [
    f.from && t('filters.ifFrom', { names: said(f.from) }),
    f.to && t('filters.ifTo', { names: said(f.to) }),
    f.subject && t('filters.ifSubject', { words: said(f.subject) }),
    f.words && t('filters.ifWords', { words: listed(f.words) }),
    f.without && t('filters.ifWithout', { words: listed(f.without) }),
    f.size && (f.sizeOp === 'larger' ? t('filters.ifLarger', { size: f.size }) : t('filters.ifSmaller', { size: f.size })),
    f.attachment && t('filters.ifAttachment'),
  ].filter((c): c is string => !!c);
}

const capital = (s: string): string => (s[0]?.toUpperCase() ?? '') + s.slice(1);
export const sentence = (parts: string[]): string => capital(commas(parts));

/** The name of a filter nobody gave one. */
export function filterName(query: string): string {
  const parts = conditions(query);
  const name = parts ? sentence(parts) : query;
  return name.length > 60 ? `${name.slice(0, 59).trimEnd()}…` : name;
}

export function describeDeed(a: RuleAction, name: (mailbox_id: number) => string): string {
  switch (a.type) {
    case 'archive': return t('filters.archiveIt');
    case 'mark_read': return t('filters.markItAsRead');
    case 'star': return t('filters.starIt');
    case 'important': return t('filters.markItAsImportant');
    case 'add_label': return t('filters.addTheLabelName', { name: name(a.mailbox_id) });
    case 'move': return t('filters.moveItToName', { name: name(a.mailbox_id) });
    case 'trash': return t('filters.moveItToTrash');
    case 'never_junk': return t('filters.neverTreatItAsSpam');
    case 'set_category': return t('filters.sortItIntoPlace', { place: categoryName(a.category) });
    case 'forward': return t('filters.forwardItToTo', { to: a.to });
    case 'quiet': return t('filters.doNotNotify');
  }
}

/** Whether it does something that mail which is already here can get as well: that cannot be forwarded late, or arrive quietly. */
export const suitsOlderMail = (actions: readonly RuleAction[]): boolean => actions.some((a) => !['forward', 'quiet', 'never_junk'].includes(a.type));

/** What a filter does, the way its form asks for it. */
export interface Deeds {
  /** Where the mail goes. A number is a folder. Only one of these can be true. */
  place: 'inbox' | 'archive' | 'trash' | number;
  labels: number[];
  category: Category | '';
  read: boolean;
  star: boolean;
  important: boolean;
  safe: boolean;
  quiet: boolean;
  /** Addresses with commas between them, or `null` for no forwarding. */
  forward: string | null;
}

export function deeds(actions: readonly RuleAction[]): Deeds {
  const has = (type: RuleAction['type']) => actions.some((a) => a.type === type);
  const move = actions.find((a) => a.type === 'move');
  const forward = actions.flatMap((a) => (a.type === 'forward' ? [a.to] : []));
  return {
    // Of several places the last resort wins, as it does when they are carried out one after another.
    place: has('trash') ? 'trash' : (move?.mailbox_id ?? (has('archive') ? 'archive' : 'inbox')),
    labels: [...new Set(actions.flatMap((a) => (a.type === 'add_label' ? [a.mailbox_id] : [])))],
    category: actions.find((a) => a.type === 'set_category')?.category ?? '',
    read: has('mark_read'), star: has('star'), important: has('important'), safe: has('never_junk'), quiet: has('quiet'),
    forward: forward.length ? forward.join(', ') : null,
  };
}

export const addresses = (list: string): string[] => [...new Set(list.split(/[,;\s]+/).filter(Boolean))];

export function actionsOf(d: Deeds): RuleAction[] {
  const out: RuleAction[] = [];
  if (d.safe) out.push({ type: 'never_junk' });
  for (const mailbox_id of d.labels) out.push({ type: 'add_label', mailbox_id });
  if (d.category) out.push({ type: 'set_category', category: d.category });
  if (d.read) out.push({ type: 'mark_read' });
  if (d.star) out.push({ type: 'star' });
  if (d.important) out.push({ type: 'important' });
  if (d.quiet) out.push({ type: 'quiet' });
  if (typeof d.place === 'number') out.push({ type: 'move', mailbox_id: d.place });
  else if (d.place !== 'inbox') out.push({ type: d.place });
  for (const to of addresses(d.forward ?? '')) out.push({ type: 'forward', to });
  return out;
}
