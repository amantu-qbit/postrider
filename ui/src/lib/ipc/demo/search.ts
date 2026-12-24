// The search syntax as far as the demo needs it: words, "phrases", operators, OR, -, ( ) and { }.

type Term = { all: Term[] } | { any: Term[] } | { not: Term } | { op: string | null; value: string; quoted: boolean };

function parse(query: string): Term {
  const tokens = query.match(/-?\w+:(?=[({])|-?\w+:"[^"]*"?|-?"[^"]*"?|-(?=[({])|[(){}]|[^\s(){}]+/g) ?? [];
  let at = 0;
  const under = (op: string, t: Term): Term =>
    'all' in t ? { all: t.all.map((x) => under(op, x)) } : 'any' in t ? { any: t.any.map((x) => under(op, x)) } : 'not' in t ? { not: under(op, t.not) } : { ...t, op: t.op ?? op };
  function group(close: string): Term {
    const out: Term[] = [];
    let either = false;
    while (at < tokens.length && tokens[at] !== close) {
      if (tokens[at] === 'OR') { at++; either = out.length > 0; continue; }
      const t = one();
      // As in many web mailers, OR joins its two neighbours and nothing beyond them.
      if (either) { const last = out.pop()!; out.push({ any: 'any' in last ? [...last.any, t] : [last, t] }); } else out.push(t);
      either = false;
    }
    at++;
    return close === '}' ? { any: out } : { all: out };
  }
  function one(): Term {
    const t = tokens[at++] ?? '';
    if (t === '(' || t === '{') return group(t === '(' ? ')' : '}');
    if (t === '-') return { not: one() };
    if (t.length > 1 && t.startsWith('-')) { tokens[--at] = t.slice(1); return { not: one() }; }
    const [, op, value] = /^(\w+):(.*)$/.exec(t) ?? [];
    if (op && !value && /[({]/.test(tokens[at] ?? '')) return under(op, one());
    return { op: op ?? null, value: (value ?? t).replaceAll('"', '').toLowerCase(), quoted: (value ?? t).startsWith('"') };
  }
  return group('');
}

/** The last query as it was understood: the same one is asked about every message in turn. */
let last: { query: string; term: Term } | null = null;

/** Whether something matches. `test` answers for one word or phrase, on its own or with an operator. */
export function evaluate(query: string, test: (op: string | null, value: string, quoted: boolean) => boolean): boolean {
  const run = (t: Term): boolean =>
    'all' in t ? t.all.every(run) : 'any' in t ? t.any.length === 0 || t.any.some(run) : 'not' in t ? !run(t.not) : t.value === '' || test(t.op, t.value, t.quoted);
  if (last?.query !== query) last = { query, term: parse(query) };
  return run(last.term);
}
