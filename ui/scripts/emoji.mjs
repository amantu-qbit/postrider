// Writes the emoji of the picker into one compact module. Not needed for building: run it when a new
// version of Unicode has reached the systems people use.
//   npm pack emojibase-data && tar xf emojibase-data-*.tgz
//   node scripts/emoji.mjs package
import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

const from = process.argv[2];
if (!from) throw new Error('Usage: node scripts/emoji.mjs <folder of the emojibase-data package>');
/** Newer ones would be empty boxes for many recipients. */
const NEWEST = 14;
const GROUPS = { 0: 'Smileys', 1: 'People', 3: 'Animals and nature', 4: 'Food and drink', 5: 'Travel and places', 6: 'Activities', 7: 'Objects', 8: 'Symbols', 9: 'Flags' };

const { version } = JSON.parse(readFileSync(join(from, 'package.json'), 'utf8'));
const licence = readFileSync(join(from, 'LICENSE'), 'utf8').trim();
const all = JSON.parse(readFileSync(join(from, 'en/data.json'), 'utf8')).filter((e) => e.version <= NEWEST);
const words = (text) => text.toLowerCase().split(/[^\p{L}\p{N}]+/u).filter(Boolean);
const line = (e) => {
  const known = new Set(words(e.label));
  const more = [...new Set((e.tags ?? []).flatMap(words))].filter((w) => !known.has(w));
  return [e.emoji, e.label.replace(/[“”]/g, '"'), ...(more.length > 0 ? [more.join(' ')] : [])].join('\t');
};
const groups = Object.entries(GROUPS).map(([n, name]) => [name, all.filter((e) => e.group === Number(n)).sort((a, b) => a.order - b.order).map(line).join('\n')]);

writeFileSync('src/lib/util/emoji.gen.ts', `/*!
emojibase-data ${version}

${licence}
*/
// Written by scripts/emoji.mjs. One line each: the emoji, its name, and more words to find it by.
export const GROUPS: readonly (readonly [name: string, emoji: string])[] = ${JSON.stringify(groups, null, 1)};
`);
console.log(`${groups.reduce((n, [, g]) => n + g.split('\n').length, 0)} emoji`);
