// Checks the catalogues of the interface and how the source uses them: `npm run check:i18n`. It finds
//  - keys that do not exist or that nobody uses, and placeholders or tags that a text needs and the source does not give
//  - texts that are written in the source instead of the catalogue, and those that would not change with the language
//  - in every language: unknown and missing texts, other placeholders or tags than in English, missing plural forms
//  - texts of the engine that are not in engine/en.json yet
// `npm run check:i18n -- de fr` prints what these languages lack in full. See docs/TRANSLATING.md.
import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync, readdirSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { parse } from 'svelte/compiler';

const ui = fileURLToPath(new URL('..', import.meta.url));
const folder = `${ui}/src/lib/i18n`;
const read = (path) => JSON.parse(readFileSync(path, 'utf8'));
const en = read(`${folder}/en.json`);
const errors = [];
const forms = (text) => (typeof text === 'string' ? { other: text } : text);
const unique = (list) => [...new Set(list)].sort();
const names = (text) => unique([...text.matchAll(/\{(\w+)\}/g)].map((m) => m[1]));
const tags = (text) => unique([...text.matchAll(/<(\w+)>/g)].map((m) => m[1]));
const same = (a, b) => a.length === b.length && a.every((x, i) => x === b[i]);

// ── The source ──

const LETTER = /\p{L}/u;
/** Names and words of protocols are the same in every language. */
const NO_TEXT = /^(Postrider|SHA-256|OpenPGP|S\/MIME|PGP|IMAP|POP3|SMTP|JMAP|MB|KB|A|Tab|Esc|Linux|Windows|macOS|Android|Cc|Bcc|bcc)$/;
/** An address, a style, a query for elements, a pattern, a key of the keyboard: whatever is for the program. */
const FOR_PROGRAM = /^(https?:|mailto:|data:|blob:|[#.:[*/\\]|(Mod|Shift|Ctrl|Alt|Meta|Control|Arrow|Page|Num)\b|[\w-]+\.example|\w+@\w|var\(|calc\(|rgb|body\{|default-src)|:not\(|[=>~^$]"|\{[^}]*:|^[\w-]+(\s*,\s*[\w-]+)*$(?<![A-Z][a-z]+)|^-+(BEGIN|END) /;
const TEXT_ATTRIBUTE = /^(label|title|placeholder|hint|confirm|text|slow|what|lead|heading|alt|back|legend|description|aria-(label|description|roledescription|valuetext|placeholder))$/;
const PLAIN_ATTRIBUTE = /^(class|style|id|for|name|type|role|href|src|sandbox|d|transform|key|k|autocomplete|tag|spellcheck|dir|lang|viewBox|rel|target|value|icon|anchor|tone|fill|keys|aria-(labelledby|describedby|controls|activedescendant|live|haspopup|autocomplete|orientation|current))$|^(data|on|bind)/;
/** In code, only what looks like a sentence or a heading counts. */
const sentence = (s) => /^[“(]?\p{Lu}[\p{L}’'-]*[a-z].*/u.test(s) && (/ [a-z]/.test(s) || /[.?!…]$/.test(s)) || /^[a-z]+( [a-z’']+){2,}/.test(s);
const FOR_PROGRAM_CALL = /^(querySelector|querySelectorAll|closest|matches|supports|matchMedia|Error|TypeError|createElement|setAttribute|getAttribute|setItem|getItem|removeItem|exec|test|warn|error|debug|insertRule|setProperty|RegExp|require)$/;

/** Texts of the catalogue that are no names of keys or elements. */
const shownWords = new Set(Object.values(en).filter((v) => typeof v === 'string' && /^\p{Lu}\p{Ll}/u.test(v) && !/^(Enter|Escape|Tab|Delete|Shift|Home|End|Space|App)$/.test(v)));

const used = new Set();
const files = execFileSync('git', ['ls-files', '-co', '--exclude-standard', 'src'], { cwd: ui }).toString().trim().split('\n')
  .filter((f) => /\.(svelte|ts)$/.test(f) && !/\.test\.ts$|\.gen\.ts$|\.d\.ts$|\/demo\/|fake-engine|lib\/i18n\//.test(f) && existsSync(`${ui}/${f}`));
/** They say something in English on purpose: a report for whoever helps, and words that others recognise. */
const ENGLISH = /about\/diagnostics\.ts$|util\/(mentions|sanitize|office|plaintext|subject|quote)\.ts$|ipc\//;

for (const file of files) {
  const source = readFileSync(`${ui}/${file}`, 'utf8');
  const isCode = file.endsWith('.ts');
  const head = isCode ? '<script lang="ts">' : '';
  const ast = parse(isCode ? `${head}${source}\n</script>` : source, { modern: true });
  const say = (node, problem) => {
    const line = source.slice(0, node.start - head.length).split('\n').length;
    // What cannot be otherwise says so: `// i18n: the name of a font`.
    if (/i18n: /.test(source.split('\n').slice(Math.max(0, line - 2), line).join('\n'))) return;
    errors.push(`${file}:${line} ${problem}`);
  };
  const written = (node, text) => say(node, `is not in the catalogue: "${text.trim().replace(/\s+/g, ' ').slice(0, 80)}"`);
  const given = (node, key, has, what) => {
    const needed = unique(Object.values(forms(en[key])).flatMap(what === 'value' ? names : tags)).filter((n) => what === 'value' || n !== 'b');
    for (const n of needed) if (!has.includes(n)) say(node, `"${key}" needs the ${what} "${n}"`);
    for (const n of has) if (!needed.includes(n) && n !== 'b' && n !== 'count') say(node, `"${key}" has no ${what} "${n}"`);
    if (what === 'value' && typeof en[key] !== 'string' && !has.includes('count')) say(node, `"${key}" depends on "count"`);
  };
  /** The names in `{ a, b: … }`, or `null` if they are not all to be seen. */
  const properties = (x) => (x?.type === 'ObjectExpression' && x.properties.every((p) => p.type === 'Property' && !p.computed) ? x.properties.map((p) => p.key.name ?? p.key.value) : null);
  const keysIn = (x) => (x?.type === 'Literal' ? [x.value] : x?.type === 'ConditionalExpression' ? [...keysIn(x.consequent), ...keysIn(x.alternate)] : []);
  const isRunning = (x) => /Function|^MethodDefinition$/.test(x.type) && x.type !== 'MethodDefinition' || x.type === 'CallExpression' && /^\$(derived|effect|inspect)/.test(x.callee.name ?? x.callee.object?.name ?? '');

  /** `live`: it is evaluated again when the language changes. `shown`: every letter in it reaches the user. */
  const visit = (x, live, shown) => {
    if (!x || typeof x !== 'object') return;
    if (Array.isArray(x)) return void x.forEach((y) => visit(y, live, shown));
    const { type } = x;
    if (typeof type !== 'string') return void Object.values(x).forEach((y) => visit(y, live, shown));
    if (/^TS(Type|Interface|Literal|Union|Mapped|Index|Enum)|StyleSheet|^Import|^Export(All)|Comment/.test(type)) return;

    if (type === 'CallExpression' && (x.callee.name === 't' || x.callee.name === 'pattern')) {
      const keys = keysIn(x.arguments[0]);
      if (!live) say(x, 'stays in the language it was started with: put it in a function, a getter or $derived');
      for (const key of keys) {
        if (!(key in en)) say(x, `there is no text "${key}"`);
        else if (!x.arguments[1]) given(x, key, [], 'value');
        else { const has = properties(x.arguments[1]); if (has && x.callee.name === 't') given(x, key, has, 'value'); }
      }
      if (keys.length === 0) visit(x.arguments[0], live, false);
      keys.forEach((k) => used.add(k));
      return visit(x.arguments[1], live, false);
    }
    if (type === 'Component' && x.name === 'T') {
      const attribute = (name) => x.attributes.find((a) => a.name === name)?.value;
      const k = attribute('k');
      const keys = Array.isArray(k) ? [k[0].data] : keysIn(k?.expression);
      const values = attribute('values');
      const snippets = [...x.fragment.nodes.filter((n) => n.type === 'SnippetBlock').map((n) => n.expression.name), ...x.attributes.filter((a) => !/^(k|values)$/.test(a.name)).map((a) => a.name)];
      for (const key of keys) {
        used.add(key);
        if (!(key in en)) { say(x, `there is no text "${key}"`); continue; }
        const has = values ? properties(values.expression) : [];
        if (has) given(x, key, has, 'value');
        given(x, key, snippets, 'tag');
      }
      if (keys.length === 0) visit(k, live, false);
      visit(x.attributes.filter((a) => a.name !== 'k'), true, false);
      return visit(x.fragment, true, false);
    }
    if (type === 'Text') { if (shown && LETTER.test(x.data) && !NO_TEXT.test(x.data.trim())) written(x, x.data); return; }
    if (type === 'Attribute') {
      if (PLAIN_ATTRIBUTE.test(x.name)) return x.value === true ? undefined : visit([x.value].flat().filter((v) => v.type === 'ExpressionTag'), true, false);
      const text = TEXT_ATTRIBUTE.test(x.name);
      if (Array.isArray(x.value)) {
        const words = x.value.filter((v) => v.type === 'Text').map((v) => v.data).join(' ');
        if (text ? LETTER.test(words) && !NO_TEXT.test(words.trim()) && !/^\S*(example\.(com|org)|name@proton\.me|-+BEGIN)/.test(words) : sentence(words)) written(x, words);
        return visit(x.value.filter((v) => v.type === 'ExpressionTag'), true, text);
      }
      return x.value === true ? undefined : visit(x.value.expression, true, text);
    }
    if (type === 'Fragment') return void x.nodes.forEach((n) => visit(n, true, true));
    if (type === 'RegularElement' && /^(style|script)$/.test(x.name)) return;
    if (type === 'ExpressionTag') return visit(x.expression, true, shown);
    if (type === 'IfBlock' || type === 'EachBlock' || type === 'KeyBlock' || type === 'AwaitBlock') {
      for (const [k, v] of Object.entries(x)) if (v && typeof v === 'object') visit(v, true, v.type === 'Fragment' && k !== 'expression');
      return;
    }
    if (type === 'CallExpression' || type === 'NewExpression') {
      const name = x.callee.name ?? x.callee.property?.name;
      visit(x.callee, live, false);
      return visit(x.arguments.filter((a) => !FOR_PROGRAM_CALL.test(name) || !/Literal$/.test(a.type)), live || isRunning(x), false);
    }
    if (type === 'BinaryExpression' && x.operator !== '+') for (const y of [x.left, x.right]) if (y.type === 'Literal' && shownWords.has(y.value) && ![x.left, x.right].some((z) => z.property?.name === 'group')) say(x, `compares with "${y.value}", which is another word in every language`);
    if (type === 'BinaryExpression' && x.operator !== '+') return visit([x.left, x.right].filter((y) => !/Literal$/.test(y.type)), live, false);
    if (type === 'MemberExpression') return visit([x.object, x.computed && x.property.type !== 'Literal' ? x.property : null], live, false);
    if (type === 'SwitchCase') return visit(x.consequent, live, shown);
    if (type === 'ConditionalExpression') { visit(x.test, live, false); return visit([x.consequent, x.alternate], live, shown); }
    if (type === 'LogicalExpression') { visit(x.left, live, x.operator === '&&' ? false : shown); return visit(x.right, live, shown); }
    if (type === 'Literal') {
      if (typeof x.value !== 'string') return;
      if (x.value in en) return void used.add(x.value);
      if (shown ? LETTER.test(x.value) && !NO_TEXT.test(x.value) && !FOR_PROGRAM.test(x.value) || / [a-z]|[a-z] /.test(x.value) && LETTER.test(x.value) : sentence(x.value) && !FOR_PROGRAM.test(x.value)) written(x, x.value);
      return;
    }
    if (type === 'TemplateLiteral') {
      const words = x.quasis.map((q) => q.value.cooked).join('\u0001');
      if (shown ? /[a-z]{2} |\s[a-z]{2}/i.test(words) || LETTER.test(words) && !FOR_PROGRAM.test(words) && !/^[\w\u0001:.@/-]+$/.test(words) : sentence(words) && !FOR_PROGRAM.test(words)) written(x, words.replaceAll('\u0001', '{…}'));
      return visit(x.expressions, live, shown);
    }
    if (type === 'Property' && x.key.name === 'group') return;
    // `{ label: 'Bold' }`: here a single word is a text as well.
    if (type === 'Property' && !x.computed && TEXT_ATTRIBUTE.test(x.key.name) && x.value.type === 'Literal' && /^\p{Lu}[a-z]/u.test(x.value.value) && !NO_TEXT.test(x.value.value)) return written(x, x.value.value);
    const inside = live || isRunning(x);
    for (const [k, v] of Object.entries(x)) {
      if (/^(type|typeAnnotation|returnType|typeParameters|typeArguments|loc|metadata)$/.test(k)) continue;
      if (k === 'key' && /^(Property|PropertyDefinition|MethodDefinition)$/.test(type) && !x.computed) continue;
      visit(v, inside, false);
    }
  };
  const before = errors.length;
  if (isCode) visit(ast.instance.content.body, false, false);
  else { visit(ast.module?.content.body, false, false); visit(ast.instance?.content.body, false, false); visit(ast.fragment, true, true); }
  if (ENGLISH.test(file)) for (let i = errors.length - 1; i >= before; i--) if (errors[i].includes('is not in the catalogue')) errors.splice(i, 1);
}
for (const key of Object.keys(en)) if (!used.has(key)) errors.push(`en.json: nobody uses "${key}"`);

// ── The languages ──

const notes = read(`${folder}/en.notes.json`);
for (const key of Object.keys(notes)) if (!(key in en)) errors.push(`en.notes.json: there is no text "${key}"`);
/** Forms that stand for more than one number, where the number has to be said. In French `one` is 0 and 1, in Russian 1, 21, 31 … */
const several = (locale) => {
  const rules = new Intl.PluralRules(locale);
  const seen = {};
  for (let n = 1; n < 1000; n++) (seen[rules.select(n)] ??= []).push(n);
  return new Set(Object.entries(seen).filter(([, list]) => list.length > 1).map(([form]) => form));
};
const summary = [];
const wanted = process.argv.slice(2);
function language(tag) {
  const all = read(`${folder}/${tag}.json`);
  const problems = [];
  const needed = new Intl.PluralRules(tag).resolvedOptions().pluralCategories;
  // French, Italian, Portuguese and Spanish have a form for whole millions, which reads like `other` here.
  const asked = needed.filter((f) => f !== 'many' || !/^(fr|it|pt|es|ca)\b/.test(tag));
  const many = several(tag);
  const missing = Object.keys(en).filter((key) => !(key in all));
  for (const [key, text] of Object.entries(all)) {
    const bad = (problem) => problems.push(`${tag}.json: "${key}" ${problem}`);
    if (!(key in en)) { bad('is unknown'); continue; }
    if ((typeof en[key] === 'string') !== (typeof text === 'string')) { bad(typeof text === 'string' ? 'needs an object with plural forms' : 'has no plural forms'); continue; }
    const english = forms(en[key]);
    const plural = typeof text !== 'string';
    if (plural) {
      for (const f of asked) if (!(f in text)) bad(`lacks the form "${f}"`);
      for (const f of Object.keys(text)) if (!needed.includes(f) && !/^=\d+$/.test(f)) bad(`has the form "${f}", which this language does not know`);
    }
    for (const [form, said] of Object.entries(forms(text))) {
      const where = plural ? `(${form}) ` : '';
      if (typeof said !== 'string' || !said.trim()) { bad(`${where}is empty`); continue; }
      // “{name}” for one and {count} for several is fine; what all forms in English have has to be in all here, too.
      const every = Object.values(english).map(names), known = unique(every.flat()), needs = known.filter((n) => every.every((l) => l.includes(n)) && !(plural && n === 'count'));
      const theirs = names(said);
      if (needs.some((n) => !theirs.includes(n)) || theirs.some((n) => !known.includes(n))) bad(`${where}has the placeholders ${theirs.join(', ') || 'none'}; in English they are ${known.join(', ') || 'none'}`);
      if (plural && english.other.includes('{count}') && many.has(form) && !said.includes('{count}')) bad(`${where}has to say {count}, for it stands for several numbers`);
      const opened = [...said.matchAll(/<(\w+)>.*?<\/\1>/gs)].map((m) => m[1]).sort();
      if (!same(opened, [...english.other.matchAll(/<(\w+)>/g)].map((m) => m[1]).sort()) || /[<>]/.test(said.replace(/<(\w+)>(.*?)<\/\1>/gs, '$2')) && !/[<>]/.test(english.other.replace(/<(\w+)>(.*?)<\/\1>/gs, '$2'))) bad(`${where}has other tags than the English text`);
      if (said !== said.trim() && english.other === english.other.trim()) bad(`${where}begins or ends with a space`);
    }
  }
  const engine = read(`${folder}/engine/en.json`);
  const path = `${folder}/engine/${tag}.json`;
  const theirs = existsSync(path) ? read(path) : {};
  for (const [key, text] of Object.entries(theirs)) {
    const bad = (problem) => problems.push(`engine/${tag}.json: "${key}" ${problem}`);
    if (!(key in engine)) bad('is unknown');
    else if (typeof text !== 'string' || !text.trim()) bad('is empty');
    else if (!same(names(key), names(text))) bad(`has the placeholders ${names(text).join(', ') || 'none'} instead of ${names(key).join(', ') || 'none'}`);
  }
  const lacking = Object.keys(engine).filter((key) => !(key in theirs));
  if (missing.length + lacking.length > 0) {
    // What is missing is shown in English. A new text must not wait for all translators, so this is no error.
    summary.push(`${tag}: ${missing.length} texts and ${lacking.length} of the engine are missing${wanted.includes(tag) ? `\n  ${[...missing, ...lacking].join('\n  ')}` : ''}`);
  }
  return problems;
}
for (const file of readdirSync(folder)) if (/^[\w-]+\.json$/.test(file) && file !== 'en.json') errors.push(...language(file.slice(0, -5)));
for (const file of readdirSync(`${folder}/engine`)) if (!existsSync(`${folder}/${file}`)) errors.push(`engine/${file}: there is no ${file} for the interface`);
try { execFileSync(process.execPath, [`${ui}/scripts/i18n-engine.mjs`, '--check'], { stdio: 'pipe' }); } catch (e) { errors.push(e.stderr.toString().trim()); }

for (const s of summary) console.log(s);
for (const e of errors) console.error(e);
if (errors.length > 0) { console.error(`${errors.length} problems`); process.exit(1); }
console.log(`${Object.keys(en).length} texts of the interface are in order`);
