// Building search queries from the form, and reading them back.
export interface Fields {
  from: string; to: string; subject: string; words: string; without: string;
  size: string; sizeOp: 'larger' | 'smaller';
  /** Spans like `7d`: not older than that, and older than that. */
  within: string; older: string;
  /** The first and the last day, `2026-12-31`, as a field for dates has them. */
  after: string; before: string;
  /** What stands behind `in:`, a word like `inbox` or the name of a mailbox in quotes. */
  where: string;
  attachment: boolean; unread: boolean; starred: boolean;
}
export const noFields: Fields = {
  from: '', to: '', subject: '', words: '', without: '', size: '', sizeOp: 'larger', within: '', older: '', after: '', before: '', where: '', attachment: false, unread: false, starred: false,
};

/** Whatever keyboards make of a quotation mark is one for the search as well. */
const straight = (s: string): string => s.replace(/[“”„‟«»＂]/g, '"');

/** The name of a label or folder. Without quotes, Read, All or Important would mean something else. */
export const named = (name: string): string => `"${straight(name).replaceAll('"', '').trim()}"`;

/** Quotes a value where the syntax would read something else into it. */
export const quote = (s: string): string => {
  const t = straight(s).replaceAll('"', '').trim();
  return /[\s(){}:]|^-|^OR$/.test(t) ? `"${t}"` : t;
};

/** In small letters and without accents, as the search compares words. */
const wordsOf = (s: string): string[] => s.normalize('NFKD').replace(/\p{M}/gu, '').toLowerCase().split(/[^\p{L}\p{N}]+/u).filter(Boolean);

/**
 * What stays of a search that is being typed when a person or a label is picked, whose `name` was found by the end
 * of it: `chart ` of `chart kofi me` for Kofi Mensah.
 */
export function inFront(typed: string, name: string): string {
  const own = wordsOf(name);
  // In a script without spaces a name is found by any part of it.
  const fits = (word: string) => own.some((n) => n.startsWith(word) || (/[\u0E00-\u0EFF\u1000-\u109F\u1780-\u17FF\u3040-\u30FF\u3400-\u9FFF\uAC00-\uD7AF]/.test(word) && n.includes(word)));
  for (const { index } of typed.matchAll(/\S+/g)) {
    const words = wordsOf(typed.slice(index).replace(/^[-({]*(?:\w+:)?/, ''));
    if (words.length && words.every(fits)) return typed.slice(0, index);
  }
  return typed.replace(/\S*$/, '');
}

/** The same when its last word is completed. What stands in quotation marks behind an operator belongs to it: `to:"kofi me`. */
export const withoutLast = (typed: string): string => typed.replace(/\S*:"[^"]*$|\S*$/, '');

/** `dana OR Kofi Mensah`: alternatives for one field. Several addresses with commas between them mean the same. */
function alternatives(typed: string): string[] {
  const value = straight(typed);
  const listed = value.split(',').map((p) => p.trim()).filter(Boolean);
  if (listed.length > 1 && listed.every((p) => /^[^\s"(){}:]+@[^\s"(){}:]+$/.test(p))) return listed;
  // Not at an OR inside of quotes, which has an odd number of them behind it.
  const parts = value.split(/(?:^|\s)OR(?=\s|$)(?=(?:[^"]*"[^"]*")*[^"]*$)/).filter((p) => quote(p));
  return parts.length ? parts : [value];
}
function condition(name: string, value: string): string {
  const all = alternatives(value).map(quote).filter(Boolean);
  return all.length > 1 ? `${name}:(${all.join(' OR ')})` : all[0] ? `${name}:${all[0]}` : '';
}

/** Closes what was left open. Otherwise it would swallow the conditions that follow. */
function closed(text: string): string {
  let out = '';
  let quoted = false;
  const open: string[] = [];
  for (const c of text) {
    if (c === '"') quoted = !quoted;
    else if (!quoted && (c === '(' || c === '{')) open.push(c === '(' ? ')' : '}');
    else if (!quoted && (c === ')' || c === '}') && open.pop() !== c) return closed(text.replace(/[(){}]/g, ' '));
    out += c;
  }
  return out + (quoted ? '"' : '') + open.reverse().join('');
}
/** What stands between spaces, except for those inside of quotes and brackets. */
function tokens(text: string): string[] {
  const out: string[] = [];
  let token = '';
  let depth = 0;
  let quoted = false;
  for (const c of `${text} `) {
    if (c === '"') quoted = !quoted;
    else if (!quoted && (c === '(' || c === '{')) depth++;
    else if (!quoted && (c === ')' || c === '}')) depth--;
    if (quoted || depth > 0 || !/\s/.test(c)) token += c;
    else if (token) { out.push(token); token = ''; }
  }
  return out;
}
/** The conditions one by one. Those with OR between them are one condition with several alternatives. */
function split(text: string): string[][] {
  const out: string[][] = [];
  /** A minus, or an operator without a value. */
  const unfinished = (t: string) => /^-?(\w+:)?$/.test(t);
  let before = '';
  for (const t of tokens(closed(straight(text)))) {
    const last = out.at(-1);
    if (t !== 'OR') {
      if (!last) out.push([t]);
      else if (before === 'OR') last.push(t);
      // It stays with what follows, whatever that may mean.
      else if (unfinished(before)) last.push(`${last.pop()} ${t}`);
      else out.push([t]);
    }
    before = t;
  }
  // Nothing followed. It must not take hold of another field.
  if (out.length && unfinished(before)) { out.at(-1)!.pop(); if (!out.at(-1)!.length) out.pop(); }
  return out;
}

/** A size as somebody writes it, `10` or `2,5`, or `null` for what is none. */
export function megabytes(size: string): number | null {
  const n = /^\d{0,6}(?:[.,]\d{1,3})?$/.test(size.trim()) ? Number(size.trim().replace(',', '.')) : 0;
  return n > 0 ? n : null;
}

/** `days` later. By the calendar, because not every day has 24 hours. */
function later(day: string, days: number): string {
  const at = new Date(`${day}T00:00:00Z`);
  at.setUTCDate(at.getUTCDate() + days);
  return at.toISOString().slice(0, 10);
}
const slashed = (day: string): string => day.replaceAll('-', '/');
/** `2026/2/1` or `2026-02-01` the way a field for dates wants it, or `null` for anything else and for the 31st of February. */
function calendar(value: string): string | null {
  const [, y, m, d] = /^(\d{4})[-/](\d{1,2})[-/](\d{1,2})$/.exec(value) ?? [];
  if (!y || !m || !d) return null;
  const day = `${y}-${m.padStart(2, '0')}-${d.padStart(2, '0')}`;
  const at = new Date(`${day}T00:00:00Z`);
  return !Number.isNaN(at.getTime()) && at.toISOString().startsWith(day) ? day : null;
}

export function build(f: Fields): string {
  const size = megabytes(f.size);
  return [
    condition('from', f.from),
    condition('to', f.to),
    condition('subject', f.subject),
    ...split(f.words).map((any) => any.join(' OR ')),
    // Without this or that means without either. A minus that was typed here as well means the same.
    ...split(f.without).flat().map((t) => t.replace(/^[-\s]+/, '')).filter(Boolean).map((t) => `-${t}`),
    size === null ? '' : `${f.sizeOp}:${size}M`,
    f.within && `newer_than:${f.within}`,
    f.older && `older_than:${f.older}`,
    f.after && `after:${slashed(f.after)}`,
    // The search takes everything before a day, and people name the last one they mean.
    f.before && `before:${slashed(later(f.before, 1))}`,
    f.where && `in:${f.where}`,
    f.attachment ? 'has:attachment' : '',
    f.unread ? 'is:unread' : '',
    f.starred ? 'is:starred' : '',
  ].filter(Boolean).join(' ');
}

/** The same conditions with the same spaces and without needless quotes, to compare them. */
const plain = (t: string): string => t.replace(/"([^"]*)"/g, (_, s: string) => quote(s)).replace(/\s+/g, ' ').replace(/([({]) | (?=[)}])/g, '$1');

/** What a condition says in the form, or `null` if no field would say exactly the same. */
function fieldFor(t: string): Partial<Fields> | null {
  const [, name, value = ''] = /^(\w+):(.+)$/s.exec(t) ?? [];
  const inner = value.replace(/^\((.*)\)$/s, '$1').trim();
  const bare = inner.replaceAll('"', '');
  switch (name) {
    case 'from': case 'to': case 'subject': {
      const text = [/^"[^"]*"$/.test(inner) ? bare : inner, inner].find((s) => plain(condition(name, s)) === plain(t));
      return text ? { [name]: text } : null;
    }
    case 'larger': case 'smaller': {
      const [, size = ''] = /^(.*)m$/i.exec(value) ?? [];
      return megabytes(size) === null ? null : { size, sizeOp: name };
    }
    case 'newer_than': return /^\d+[dwmy]$/.test(value) ? { within: value } : null;
    case 'older_than': return /^\d+[dwmy]$/.test(value) ? { older: value } : null;
    case 'after': case 'before': {
      const day = calendar(value);
      return day === null ? null : name === 'after' ? { after: day } : { before: later(day, -1) };
    }
    case 'in': return /^(?:"[^"]+"|[^\s"(){}]+)$/.test(value) ? { where: value } : null;
    case 'has': return value === 'attachment' ? { attachment: true } : null;
    case 'is': return value === 'unread' ? { unread: true } : value === 'starred' ? { starred: true } : null;
    default: return null;
  }
}

/** The form for a query. What the form has no field for stays in "words", or in "without" if it has a minus. */
export function parse(query: string): Fields {
  const f: Fields = { ...noFields };
  const words: string[] = [];
  const without: string[] = [];
  for (const any of split(query)) {
    const t = any.join(' OR ');
    const found = any.length === 1 ? fieldFor(t) : null;
    // A field holds one condition. `sizeOp` always has a value, but only means something next to a size.
    const free = (k: string) => { const key = k as keyof Fields; return !f[key] || f[key] === found![key] || (key === 'sizeOp' && !f.size); };
    if (found && Object.keys(found).every(free)) Object.assign(f, found);
    else if (any.length === 1 && /^-[^-\s]/.test(t)) without.push(t.slice(1));
    else words.push(t);
  }
  return { ...f, words: words.join(' '), without: without.join(' ') };
}
