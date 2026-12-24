// What the engine says, in the language of the user. It speaks English everywhere, also in its log, so that it can be
// compared and searched for; only what is shown goes through here. Its texts are collected from its source into
// engine/en.json (`npm run i18n:engine`), and a translation is found by the English text itself.
import { fill, language } from './i18n.svelte';

type Catalogue = Record<string, string>;
interface Pattern { find: RegExp; names: string[]; text: string }

const escape = (s: string): string => s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
const NAME = /\{(\w+)\}/g;

const compiled = new WeakMap<Catalogue, Pattern[]>();
/** Those with a value in them. Whatever says the most by itself comes first, for `{name}: {why}` fits nearly everything. */
function patterns(all: Catalogue): Pattern[] {
  let list = compiled.get(all);
  if (!list) {
    list = Object.entries(all).filter(([english]) => english.includes('{')).map(([english, text]) => ({ size: english.replace(NAME, '').length, english, text }))
      .sort((a, b) => b.size - a.size)
      .map(({ english, text }) => {
        const parts = english.split(NAME);
        return { find: new RegExp(`^${parts.map((p, i) => (i % 2 ? '([^]+?)' : escape(p))).join('')}$`), names: parts.filter((_, i) => i % 2 === 1), text };
      });
    compiled.set(all, list);
  }
  return list;
}

const OPEN = /[^.!?…:。！？।؟۔]$/;
const MONTHS = ['January', 'February', 'March', 'April', 'May', 'June', 'July', 'August', 'September', 'October', 'November', 'December'];
const DAYS = ['Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday', 'Sunday'];
/** "March 15", and "Monday, Tuesday and Friday": when something happens again. Every language has its own way for these, and the system knows it. */
function calendar(said: string, all: Catalogue): string | null {
  const list = (items: string[]): string => new Intl.ListFormat(language.locale, { type: 'conjunction' }).format(items);
  // Also "March and June 15".
  const date = /^(.+) (\d{1,2})$/.exec(said);
  const months = date?.[1]!.split(/, | and /).map((m) => MONTHS.indexOf(m));
  if (date && months?.every((m) => m >= 0)) {
    const form = new Intl.DateTimeFormat(language.locale, { month: 'long', day: 'numeric', calendar: 'gregory' });
    // A year that has a 29 February.
    return list(months.map((m) => form.format(new Date(2024, m, Number(date[2])))));
  }
  const items = said.split(/, | and /);
  const among = (known: (item: string) => boolean): boolean => items.length > 1 && items.every(known);
  if (!among((i) => /^\d{1,2}$/.test(i)) && !among((i) => MONTHS.includes(i)) && !among((i) => DAYS.includes(i))) return null;
  return list(items.map((i) => all[i] ?? i));
}

/** `null` if it is not known. A headline of the engine can stand within a sentence of it, and the other way round, so the full stop does not count. */
function find(said: string, all: Catalogue, depth: number): string | null {
  if (Object.hasOwn(all, said)) return all[said]!;
  if (OPEN.test(said) && Object.hasOwn(all, `${said}.`)) return all[`${said}.`]!.replace(/[.。।۔]$/, '');
  if (said.endsWith('.') && Object.hasOwn(all, said.slice(0, -1))) return `${all[said.slice(0, -1)]}.`;
  // How long it goes on comes last, and has to go first, or it is taken for a part of the day.
  const last = /^(.+), until ([A-Z][a-z]{2}) (\d{1,2}), (\d{4})$/.exec(said);
  const month = last ? MONTHS.findIndex((m) => m.startsWith(last[2]!)) : -1;
  const until = all['{how_often}, until {date}'];
  if (last && month >= 0 && until) {
    const date = new Date(Number(last[4]), month, Number(last[3]));
    return fill(until, { how_often: whole(last[1]!, all, depth), date: new Intl.DateTimeFormat(language.locale, { dateStyle: 'medium', calendar: 'gregory' }).format(date) });
  }
  const times = /^(.+), (?:(1) time|(\d+) times)$/.exec(said);
  const often = times && all[times[2] ? '{how_often}, 1 time' : '{how_often}, {n} times'];
  if (often) return fill(often, { how_often: whole(times[1]!, all, depth), n: times[3] });
  const when = calendar(said, all);
  if (when !== null) return when;
  // A value can be one of these texts itself.
  if (depth < 3) {
    for (const { find: at, names, text } of patterns(all)) {
      const m = at.exec(said);
      if (m) return fill(text, Object.fromEntries(names.map((name, i) => [name, whole(m[i + 1]!, all, depth + 1)])));
    }
  }
  return null;
}
function whole(said: string, all: Catalogue, depth: number): string {
  // The engine puts its own sentences one after another, too. As many of them as belong together are looked up together.
  const parts = said.split(/(?<=[.!?]) (?=[\p{Lu}“])/u);
  const out: string[] = [];
  let known = false;
  for (let from = 0; from < parts.length;) {
    let to = parts.length;
    let text: string | null = null;
    for (; to > from && text === null; to--) text = find(parts.slice(from, to).join(' '), all, depth);
    known ||= text !== null;
    out.push(text ?? parts[from]!);
    from = text === null ? from + 1 : to + 1;
  }
  return known ? out.join(/^(ja|zh)\b/.test(language.tag) ? '' : ' ') : said;
}

/** A text of the engine as the user reads it. In English, and if it is not known, it stays as it is: a server can have said it. */
export function engine(said: string): string {
  const all = language.engine;
  return !said || Object.keys(all).length === 0 ? said : whole(said, all, 0);
}
