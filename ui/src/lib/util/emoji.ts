// Emoji for the picker: what there is, how it is found, and how the arrow keys move through it.
import { GROUPS } from './emoji.gen';

export interface Emoji { text: string; name: string }
export interface Section { name: string; items: readonly Emoji[] }
interface Entry extends Emoji { words: string[]; more: string[] }

const split = (text: string) => text.toLowerCase().split(/[^\p{L}\p{N}]+/u).filter(Boolean);
const entries = GROUPS.map(([name, lines]) => ({
  name,
  items: lines.split('\n').map((line): Entry => {
    const [text = '', label = '', more = ''] = line.split('\t');
    return { text, name: label, words: split(label), more: more.split(' ') };
  }),
}));
export const sections: readonly Section[] = entries;
const all = entries.flatMap((s) => s.items);
/** What was used before. A newer version, or another device, may know more of them than this one. */
export const known = (texts: readonly string[]): Emoji[] => texts.map((text) => all.find((e) => e.text === text) ?? { text, name: text });

/** Every word has to begin a word that belongs to it. What is in the name counts more than the rest. */
export function findEmoji(text: string, most = 180): Emoji[] {
  const wanted = split(text);
  // Somebody pasted the thing itself.
  if (wanted.length === 0) return all.filter((e) => e.text === text.trim());
  const hits: [score: number, e: Entry][] = [];
  for (const e of all) {
    let score = 0;
    for (const w of wanted) {
      const s = e.words[0] === w ? 4 : e.words.includes(w) ? 3 : e.words.some((x) => x.startsWith(w)) ? 2 : e.more.includes(w) ? 2 : e.more.some((x) => x.startsWith(w)) ? 1 : 0;
      if (s === 0) { score = 0; break; }
      score += s;
    }
    if (score > 0) hits.push([score, e]);
  }
  return hits.sort((a, b) => b[0] - a[0]).slice(0, most).map(([, e]) => e);
}

/**
 * The next one in a direction, with the sections below each other and `columns` in a line. Up and
 * down keep the column, also from one section to the next.
 */
export function moveInGrid(sizes: readonly number[], at: number, key: 'ArrowLeft' | 'ArrowRight' | 'ArrowUp' | 'ArrowDown', columns: number): number {
  const total = sizes.reduce((n, s) => n + s, 0);
  if (total === 0) return 0;
  if (key === 'ArrowLeft') return Math.max(0, at - 1);
  if (key === 'ArrowRight') return Math.min(total - 1, at + 1);
  const rows: { start: number; length: number }[] = [];
  let start = 0;
  for (const size of sizes) {
    for (let i = 0; i < size; i += columns) rows.push({ start: start + i, length: Math.min(columns, size - i) });
    start += size;
  }
  const row = rows.findIndex((r) => at >= r.start && at < r.start + r.length);
  const next = rows[row + (key === 'ArrowDown' ? 1 : -1)];
  return next ? next.start + Math.min(at - rows[row]!.start, next.length - 1) : at;
}
