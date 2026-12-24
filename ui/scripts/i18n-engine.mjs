// Collects what the engine and the program say to the user from the Rust source into src/lib/i18n/engine/en.json, where
// the English text is the key: `npm run i18n:engine`. With `--check` nothing is written, and a difference is an error.
import { execFileSync } from 'node:child_process';
import { readFileSync, writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { also, never, variants } from './i18n-engine.words.mjs';

export const root = fileURLToPath(new URL('../..', import.meta.url));
const catalogue = fileURLToPath(new URL('../src/lib/i18n/engine/en.json', import.meta.url));

/** Rust files whose texts can come before the user. Test servers, tests and the command line speak to developers. */
export const files = () => execFileSync('git', ['ls-files', '-co', '--exclude-standard', 'crates', 'apps/desktop/src'], { cwd: root }).toString().trim().split('\n')
  .filter((f) => f.endsWith('.rs') && !/(^|\/)(tests?|mock|examples|benches|testing|timing|fixtures)(\/|\.rs$)|tests\.rs$|_tests?\/|\/build\.rs$|store\/src\/model|desktop\/src\/(args|harden|host|words)\.rs$|store\/src\/(checkup|summary)|search\/(check|ispdb)\.rs$|mime\/src\/(build|category)|crates\/(types|xtask|testkit)/.test(f));

/** Every string of a file, with what stands before it. Comments and modules that are only for tests are left out. */
export function* strings(source) {
  const cut = source.search(/#\[cfg\((?:all\()?test[^\]]*\]\s*(?:pub(?:\(crate\))? )?mod \w+ \{/);
  const end = cut < 0 ? source.length : cut;
  let i = 0;
  while (i < end) {
    const c = source[i];
    if (source.startsWith('//', i)) { i = source.indexOf('\n', i); if (i < 0) return; continue; }
    if (source.startsWith('/*', i)) { i = source.indexOf('*/', i) + 2; continue; }
    if (c === "'") { i += /^'(\\.[^']*|[^'\\])'/.exec(source.slice(i, i + 14))?.[0].length ?? 1; continue; }
    const raw = /^b?r(#*)"/.exec(source.slice(i, i + 8));
    if (raw && !/\w/.test(source[i - 1] ?? ' ')) { i = source.indexOf(`"${raw[1]}`, i + raw[0].length) + 1 + raw[1].length; continue; }
    if (c !== '"') { i++; continue; }
    let j = i + 1;
    while (source[j] !== '"') j += source[j] === '\\' ? 2 : 1;
    yield { text: source.slice(i + 1, j).replace(/\\\n\s*/g, ''), before: source.slice(Math.max(0, i - 160), i) };
    i = j + 1;
  }
}

export const LOGGED = /\b(?:debug|info|warn|error|trace|panic|assert|assert_eq|assert_ne|debug_assert|debug_assert_eq|unreachable|expect|todo|event|span)!?\((?:[^()"]|\([^()]*\))*$/;
export const PROTOCOL = /\\r|\\0|=\\"|0x|<\/|<\{|::|^(?:SELECT|INSERT|UPDATE|DELETE|CREATE|WITH|PRAGMA|DROP|ALTER|EXISTS|UNION|ANALYZE|VACUUM|ATTACH|BEGIN|FROM|WHERE|UID|FETCH|HEADER|KEYWORD|NOTIFY|FLAGS|BEFORE|SINCE|ID|X-[A-Z])\b/;
/** A sentence, rather than a word of a protocol: it begins like one and has words in small letters. */
const sentence = (s) => /^(?:[“(]?\p{Lu}|\{)/u.test(s) && / /.test(s) && /[a-z]{2}/.test(s.replace(/\{[^}]*\}/g, '')) && /[a-z\]}”)“{] [a-z“{(]|^\p{Lu}[a-z]+ [a-z]/u.test(s);

/** A mistake of the program below the engine. Nobody can do anything about it, and it should never happen. */
const internal = (file, before) => /^crates\/(graph|ews|imap|jmap|mime|net|pop3|sieve|smtp|store)\//.test(file) && /(?:\binternal\(|ErrorKind::Internal,)\s*(?:format!\(\s*)?$/.test(before);

/** As the catalogue has it: `{n:>2}` is `{n}`, and what has no name is numbered. */
export function named(s) {
  let n = 0;
  return s.replace(/\\"/g, '"').replace(/\\'/g, "'").replace(/\\n/g, '\n').replace(/\\u\{([0-9a-f]+)\}/gi, (_, x) => String.fromCodePoint(parseInt(x, 16))).replace(/\\\\/g, '\\').replace(/\{\{/g, '\u0001').replace(/\}\}/g, '\u0002')
    .replace(/\{(\w*)(?::[^}]*)?\}/g, (_, name) => `{${(name || `value${++n > 1 ? n : ''}`).toLowerCase()}}`).replace(/\u0001/g, '{').replace(/\u0002/g, '}').trim();
}

/** Values without a name in the source, by what stands around them. */
const NAMES = [[/^\{value\} \(reported by/, 'why'], [/^Signed in: \{names\}\. Expected: \{value\}/, 'address'], [/does not speak \{value\}/, 'protocol'], [/^Nothing after \{value\}/, 'name'], [/signing in at \{value\}/, 'host'], [/not available \(\{value\}/, 'status'],
  [/\{value\} comes first|Mail that \{value\}/, 'name'], [/port \{value2?\}/, 'port'], [/(?:on|until) \{value\}/, 'date'], [/: \{value\}$/, 'why'], [/\{value\} MB/, 'size'], [/\{value2\} MB/, 'most'], [/ with \{value\}/, 'program'], [/^\{value\} [a-z]|connection to \{value\}|There is \{value\}/, 'host']];
const telling = (t) => NAMES.reduce((text, [where, name]) => text.replace(where, (m) => m.replace(/\{value2?\}/, `{${name}}`)), t);

/** All that the desktop says by itself, whatever it looks like. */
const WORDS = 'apps/desktop/src/words.rs';
export function collect() {
  const found = new Map();
  for (const { text } of strings(readFileSync(`${root}/${WORDS}`, 'utf8'))) found.set(named(text), WORDS);
  const add = (text, where) => { for (const v of variants(text)) { const t = telling(v); if (!found.has(t)) found.set(t, where); } };
  for (const file of files()) {
    for (const { text, before } of strings(readFileSync(`${root}/${file}`, 'utf8'))) {
      if (/\b(?:say|fill|own)\($/.test(before.trimEnd()) && file.startsWith('apps/desktop/') && !found.has(named(text))) throw new Error(`${file}: "${text}" is missing in ${WORDS}`);
      if (!sentence(text) || PROTOCOL.test(text) || LOGGED.test(before) || internal(file, before)) continue;
      const t = named(text);
      if (!never.some((r) => (typeof r === 'string' ? r === t : r.test(t)))) add(t, file);
    }
  }
  for (const text of also) add(text, 'i18n-engine.words.mjs');
  return found;
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const found = collect();
  const text = `${JSON.stringify(Object.fromEntries([...found.keys()].sort().map((t) => [t, t])), null, 2)}\n`;
  if (process.argv.includes('--where')) for (const [t, where] of found) console.log(`${where}\t${t}`);
  else if (!process.argv.includes('--check')) { writeFileSync(catalogue, text); console.log(`${found.size} texts`); }
  else if (readFileSync(catalogue, 'utf8') !== text) { console.error('The engine says something else than engine/en.json. Run `npm run i18n:engine`.'); process.exit(1); }
}
