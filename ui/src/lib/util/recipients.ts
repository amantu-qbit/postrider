// Recipients as people type and paste them: one at a time, or a whole list from another program.
import { t } from '$lib/i18n/i18n.svelte';
import type { Address } from '$lib/ipc/client';

/** Marks for the direction of text and other invisible things that come along when copying. */
const INVISIBLE = /[\u00ad\u061c\u200b\u200e\u200f\u202a-\u202e\u2060-\u206f\ufeff]/g;
/** These two are invisible as well, but names in some scripts, and some emoji, are not the same without them. */
const JOINERS = /[\u200c\u200d]/g;
const DOMAIN = /^(?:(?!-)[\p{L}\p{M}\p{N}-]{1,63}(?<!-)\.)+(?![\p{N}]+$)(?!-)[\p{L}\p{M}\p{N}-]{2,63}(?<!-)$/u;
const LITERAL = /^\[(?:\d{1,3}(?:\.\d{1,3}){3}|IPv6:[\da-f:.]+)\]$/i;
/** Everything an address may contain before the @ without being put in quotes, in any script. */
const LOCAL = /^[^\s@<>()[\]\\,;:"\p{Cc}]+$/u;
const QUOTED = /^"(?:[^"\\\p{Cc}]|\\.)+"$/u;

/** What is wrong with an address, for the person who typed it. `null` if nothing is. */
export function objection(email: string): string | null {
  const at = email.lastIndexOf('@');
  if (email === '') return t('compose.thereIsANameButNo');
  if (at < 0) return t('compose.textIsNotAnAddressIt', { text: email });
  const local = email.slice(0, at);
  const domain = email.slice(at + 1);
  if (local === '') return t('compose.textHasNothingBeforeThe', { text: email });
  if (domain === '') return t('compose.textHasNothingAfterThe', { text: email });
  if (/\s/.test(email) && !QUOTED.test(local)) return t('compose.textContainsASpace', { text: email });
  if (local.includes('@') && !QUOTED.test(local)) return t('compose.textHasMoreThanOne', { text: email });
  if (!LOCAL.test(local) && !QUOTED.test(local)) return t('compose.textContainsACharacterThatIs', { text: email });
  if (local.length > 64 || email.length > 254) return t('compose.textIsTooLongForAn', { text: `${email.slice(0, 24)}…` });
  if (LITERAL.test(domain) || DOMAIN.test(domain)) return null;
  if (!domain.includes('.')) return t('compose.textIsIncompleteSomethingLikeCom', { text: email });
  return t('compose.textCannotBeTheNameOf', { text: domain });
}
export const isAddress = (email: string): boolean => objection(email) === null;

/** Without line breaks and other control characters, which have no place in a header. */
export const oneLine = (s: string): string => s.replace(/[\p{Cc}\u2028\u2029]+/gu, ' ');
const tidy = (s: string) => oneLine(s.replace(INVISIBLE, '')).replace(/[\s\u00a0]+/g, ' ').trim();
/** Full-width letters and signs, as an input method for Chinese or Japanese leaves them. */
const narrow = (s: string) => s.replace(/[\uff01-\uff5e]/g, (c) => String.fromCharCode(c.charCodeAt(0) - 0xfee0));
/** The part after the @ does not care about case, the part before it might. */
function normal(email: string): string {
  const e = narrow(email.replace(JOINERS, '')).normalize('NFC');
  const at = e.lastIndexOf('@');
  return at < 0 ? e : e.slice(0, at + 1) + e.slice(at + 1).replace(/[\u3002\uff61]/g, '.').toLowerCase();
}

export const sameAddress = (a: string, b: string): boolean => a.toLowerCase() === b.toLowerCase();

/** Quotation marks around a name, as different languages and programs set them. */
const QUOTES = [['"', '"'], ["'", "'"], ['“', '”'], ['„', '“'], ['‘', '’'], ['«', '»'], ['»', '«']] as const;
function named(name: string, email: string): Address {
  let n = tidy(name).replace(/^[,;:]+|[,;:]+$/g, '').trim();
  const around = n.length > 1 ? QUOTES.find(([a, b]) => n.startsWith(a) && n.endsWith(b)) : undefined;
  if (around) n = n.slice(1, -1).replace(/\\(.)/g, '$1').trim();
  // The other one got lost on the way.
  else if (/^["“„«][^"“”„»]*$/.test(n)) n = n.slice(1).trim();
  return { name: n === '' || sameAddress(n, email) ? null : n, email };
}

/** Cuts at the separators that are not part of a quoted name, a comment or an address in brackets. */
function split(text: string, separators: string): string[] {
  const out: string[] = [];
  let part = '';
  let end = '';
  for (let i = 0; i < text.length; i++) {
    const c = text[i]!;
    if (end === '' && separators.includes(c)) { out.push(part); part = ''; continue; }
    if (c === '\\' && end === '"') { part += c + (text[++i] ?? ''); continue; }
    if (end !== '') { if (c === end) end = ''; }
    // A lone quotation mark, bracket or parenthesis must not swallow the rest of the list.
    else if (c === '"' && closes(text, i, '"')) end = '"';
    else if (c === '<' && closes(text, i, '>')) end = '>';
    else if (c === '(' && closes(text, i, ')')) end = ')';
    part += c;
  }
  out.push(part);
  return out.map((p) => p.trim());
}
const cut = (text: string, separators: string) => split(text, separators).filter((p) => p !== '');
function closes(text: string, from: number, end: string): boolean {
  const at = text.indexOf(end, from + 1);
  const line = text.indexOf('\n', from);
  return at > 0 && (line < 0 || at < line || end === '"');
}

const ANGLE = /<([^<>]*)>/;
/** `Jane (jane@example.org)`, `Jane [mailto:jane@example.org]`, or only the brackets. */
const BRACKETS = /^([^<>]*?)\s*[([]\s*(?:mailto:)?([^\s<>()[\]]+@[^\s<>()[\]]+)\s*[)\]]\W*$/i;
const LOOSE = /[^\s<>"(),;:]+@[^\s<>"(),;:]+/g;
/** An address in a text, without the punctuation and the quotation marks around it. */
function bare(found: string): string {
  const e = found.replace(/^[<([{'"«»“”„‘’]+/, '');
  // `jane@[192.0.2.1]` needs its bracket.
  return normal(/@\[/.test(e) ? e : e.replace(/[.,;:!?>)\]}'"«»“”„‘’]+$/, ''));
}
/** What stands before an address without brackets, or behind it. */
const loose = (name: string) => name.replace(/^[\s,;:>)\]–—-]+|[\s,;:<([–—-]+$/g, '');

/** One entry of a list, which can still turn out to be several addresses with spaces between them. */
function entry(raw: string): Address[] {
  const text = raw.replace(INVISIBLE, '').trim();
  const angle = ANGLE.exec(text);
  if (angle) {
    const email = angle[1]!.replace(/^mailto:/i, '').trim();
    const rest = text.slice(angle.index + angle[0].length).trim();
    const first = named(text.slice(0, angle.index), email.includes('@') ? bare(email) : email);
    return rest.includes('@') ? [first, ...entry(rest)] : [first];
  }
  if (/^mailto:/i.test(text)) {
    let path = text.slice(7).split('?')[0]!;
    try { path = decodeURIComponent(path); } catch { /* as it stands */ }
    return parseRecipients(path);
  }
  const comment = /^(\S+@\S+)\s+\(([^()@]*)\)$/.exec(text);
  if (comment) return [named(comment[2]!, bare(comment[1]!))];
  const brackets = BRACKETS.exec(text);
  if (brackets && !brackets[1]!.includes('@')) return [named(loose(brackets[1]!), bare(brackets[2]!))];
  const found = [...text.matchAll(LOOSE)];
  if (found.length === 0) return [{ name: null, email: tidy(text) }];
  // `Ann Example ann@example.org`, as it comes out of a spreadsheet.
  if (found.length === 1) return [named(loose(text.replace(found[0]![0], ' ')), bare(found[0]![0]))];
  // Several, with or without names before them. In the middle of a sentence there are none.
  const before = found.map((m, i) => loose(i === 0 ? text.slice(0, m.index) : text.slice(found[i - 1]!.index + found[i - 1]![0].length, m.index)));
  const names = before.every((n) => /^["'“„«]?[\p{Lu}\p{Lo}]/u.test(n) && n.split(/\s+/).length <= 4);
  return found.map((m, i) => named(names ? before[i]! : '', bare(m[0])));
}

/** A piece that is nothing but an address, or `null`. */
function alone(piece: string): string | null {
  const text = piece.replace(INVISIBLE, '').replace(/^"(.*)"$/s, '$1').trim();
  const m = /^<?(?:mailto:)?([^\s<>"(),;:]+@[^\s<>"(),;:]+)>?$/i.exec(text);
  return m && isAddress(bare(m[1]!)) ? bare(m[1]!) : null;
}
/** Lines of a table: the address is in the same column everywhere, and the name in those before it, or behind it. */
function table(lines: readonly string[]): Address[] | null {
  for (const by of ['\t', ',', ';']) {
    const rows = lines.map((l) => split(l, by));
    const columns = rows[0]?.length ?? 0;
    if (columns < 2 || rows.some((r) => r.length !== columns)) continue;
    const at = rows.at(-1)!.findIndex((c) => alone(c) !== null);
    if (at < 0) continue;
    // The first line may say what the columns are.
    const body = rows[0]!.some((c) => c.includes('@')) ? rows : rows.slice(1);
    if (body.length < 2 || !body.every((r) => r.every((c, i) => (i === at ? alone(c) !== null : !c.includes('@'))))) continue;
    return body.map((r) => named((at > 0 ? r.slice(0, at) : r.slice(1, 2)).map((c) => c.replace(/^"(.*)"$/s, '$1')).join(' '), alone(r[at]!)!));
  }
  return null;
}

/**
 * Reads any list of recipients: `Ann <a@x>, b@y; "Doe, J" <c@z>`, one per line, a table, or with `mailto:`.
 * What is not an address comes back all the same, so that it can be shown and corrected.
 */
export function parseRecipients(text: string): Address[] {
  const lines = cut(text.replace(/\r\n?|\u2028|\u2029/g, '\n').replace(/[\uff0c\u3001]/g, ',').replace(/\uff1b/g, ';').replace(/\uff20/g, '@').replace(/\uff1c/g, '<').replace(/\uff1e/g, '>'), '\n')
    // Marks of a list in a text.
    .map((l) => l.replace(/^(?:[•◦▪‣·*–—-]|\d{1,3}[.)])\s+/, ''));
  const rows = lines.length > 1 ? table(lines) : null;
  if (rows) return rows;
  const out: Address[] = [];
  for (const line of lines) {
    for (const piece of cut(line, ';')) {
      // `Team: a@x, b@y;` names a group. The name is of no use to the recipients.
      const group = /^([^<>"@:[(]+):(?!\/)(.*)$/s.exec(piece);
      const body = group && !/^mailto$/i.test(group[1]!.trim()) ? group[2]! : piece;
      const parts = cut(body, ',');
      // `Jane Doe, jane@x`: a name of several words is no address that somebody forgot to complete.
      if (parts.length === 2 && alone(parts[1]!) !== null && /^[^@<>]+\s[^@<>]+$/.test(parts[0]!)) { out.push(named(parts[0]!, alone(parts[1]!)!)); continue; }
      for (let i = 0; i < parts.length; i++) {
        let part = parts[i]!;
        // `Doe, Jane <jane@x>`: many address books write the family name first and forget the quotes.
        const next = parts[i + 1];
        if (!part.includes('@') && !part.includes('<') && next !== undefined && ANGLE.test(next) && !/^\s*[<"]/.test(next) && part.split(/\s+/).length <= 3) { part = `${part}, ${next}`; i++; }
        out.push(...entry(part));
      }
    }
  }
  return out;
}

/** Whether pasted text is a list of recipients rather than a word to search for. */
export const looksLikeList = (text: string): boolean => /\S[@\uff20]\S/.test(text);

/** The way it is written in the field of another program. Read back, it gives the same. */
export function formatRecipient(a: Address): string {
  if (!a.name) return a.email;
  return `${/[",;:<>@()[\]\\]|^\s|\s$|^'.*'$/.test(a.name) ? `"${a.name.replace(/(["\\])/g, '\\$1')}"` : a.name} <${a.email}>`;
}
export const formatRecipients = (list: readonly Address[]): string => list.map(formatRecipient).join(', ');

/** Adds to a field what is not in it yet. A name that was missing is taken over. */
export function addRecipients(list: readonly Address[], more: readonly Address[], at = list.length): Address[] {
  const out = [...list];
  let i = at;
  for (const a of more) {
    const known = out.findIndex((x) => sameAddress(x.email, a.email));
    if (known < 0) out.splice(i++, 0, a);
    else if (!out[known]!.name && a.name) out[known] = { ...out[known]!, name: a.name };
  }
  return out;
}
