import { evaluate } from '$lib/ipc/demo/search';
import { describe, expect, it } from 'vitest';
import { build, inFront, megabytes, named, noFields, parse, quote, withoutLast, type Fields } from './query';

describe('search form', () => {
  it('writes only the fields that are filled in', () => {
    expect(build(noFields)).toBe('');
    expect(build({ ...noFields, from: 'dana', subject: 'proof print', attachment: true })).toBe('from:dana subject:"proof print" has:attachment');
    expect(build({ ...noFields, without: 'draft "old version"', size: '5', within: '7d', where: named('Harbour maps') })).toBe('-draft -"old version" larger:5M newer_than:7d in:"Harbour maps"');
  });

  it('reads back what it wrote', () => {
    const f = { from: 'dana@x.example', to: 'me', subject: 'proof print', words: 'harbour "two words"', without: 'draft "old version"', size: '2.5', sizeOp: 'smaller' as const, within: '1m', older: '3d', after: '2026-01-31', before: '2026-12-31', where: 'inbox', attachment: true, unread: true, starred: true };
    expect(parse(build(f))).toEqual(f);
  });

  it('names the last day although the search takes everything before one', () => {
    expect(build({ ...noFields, after: '2026-02-01', before: '2026-02-28' })).toBe('after:2026/02/01 before:2026/03/01');
    expect(build({ ...noFields, before: '2026-12-31' })).toBe('before:2027/01/01');
    expect(parse('after:2026-2-1 before:2024/3/1')).toEqual({ ...noFields, after: '2026-02-01', before: '2024-02-29' });
    // Whatever is no day of the calendar, or is written in another way, stays as it is.
    for (const q of ['after:2026/02/31', 'before:2026/13/01', 'after:2026', 'before:1798047493', 'after:01/02/2026']) expect(parse(q)).toEqual({ ...noFields, words: q });
  });

  it('keeps what it has no field for', () => {
    for (const q of ['label:money filename:pdf rfc822msgid:abc', 'from:a from:b', '(from:a OR from:b) is:unread', '-from:spam larger:10k is:muted has:drive', '{a b} -c']) {
      const back = build(parse(q)).split(' ').sort();
      expect(back).toEqual(q.split(' ').sort());
    }
  });

  it('knows alternatives within a field', () => {
    expect(build({ ...noFields, from: 'dana@x.example OR "Kofi Mensah"', words: 'draft' })).toBe('from:(dana@x.example OR "Kofi Mensah") draft');
    expect(build({ ...noFields, from: 'dana@x.example, kofi@y.example,' })).toBe('from:(dana@x.example OR kofi@y.example)');
    expect(build({ ...noFields, from: 'Whitlock, Dana' })).toBe('from:"Whitlock, Dana"');
    expect(parse('from:(a@x.example OR b@x.example) subject:proof')).toEqual({ ...noFields, from: 'a@x.example OR b@x.example', subject: 'proof' });
    for (const q of ['from:(a OR b) to:(c OR "d e")', 'subject:c from:(a b)', 'from:(a OR b) OR subject:c', '-from:(a OR b)', 'from:(a OR (b c))', 'from:(a OR b) from:(c OR d)']) {
      expect(build(parse(q))).toBe(q);
    }
  });

  it('takes names with spaces as alternatives', () => {
    expect(build({ ...noFields, from: 'Kofi Mensah OR Dana Whitlock' })).toBe('from:("Kofi Mensah" OR "Dana Whitlock")');
    expect(build({ ...noFields, from: 'dana OR ' })).toBe('from:dana');
    expect(parse('subject:"this OR that"').subject).toBe('"this OR that"');
  });

  it('excludes each word and each group, however it was typed', () => {
    expect(build({ ...noFields, without: 'draft OR sketch' })).toBe('-draft -sketch');
    expect(build({ ...noFields, without: '(old map) -proof from:"Dana Whitlock"' })).toBe('-(old map) -proof -from:"Dana Whitlock"');
    expect(parse('-(old map) -from:dana map').without).toBe('(old map) from:dana');
  });

  it('keeps alternatives among the words apart from the other fields', () => {
    const f = { ...noFields, from: 'dana', words: 'proof OR print', attachment: true };
    expect(build(f)).toBe('from:dana proof OR print has:attachment');
    expect(parse(build(f))).toEqual(f);
    // Half typed: the next field is not the alternative.
    expect(build({ ...f, words: 'proof OR' })).toBe('from:dana proof has:attachment');
  });

  it('does not let a quote or bracket that is still open swallow the other fields', () => {
    expect(build({ ...noFields, words: 'the "old map', unread: true })).toBe('the "old map" is:unread');
    expect(build({ ...noFields, words: '{map (atlas', unread: true })).toBe('{map (atlas)} is:unread');
    expect(build({ ...noFields, words: 'map) atlas', unread: true })).toBe('map atlas is:unread');
  });

  it('never lets a value break out of its quotes', () => {
    expect(quote('a" OR is:starred "')).toBe('"a OR is:starred"');
    expect(quote('Dana “Boss” Whitlock')).toBe('"Dana Boss Whitlock"');
    expect(quote('OR')).toBe('"OR"');
    expect(named('Fotos „Urlaub“ (alt)')).toBe('"Fotos Urlaub (alt)"');
  });

  it('keeps labels apart from states and places of the same name', () => {
    for (const name of ['Read', 'Important', 'All', 'Archive', 'inbox']) {
      const q = build({ ...noFields, where: named(name) });
      expect(q).toBe(`in:"${name}"`);
      expect(parse(q)).toEqual({ ...noFields, where: `"${name}"` });
    }
    expect(parse('in:inbox').where).toBe('inbox');
    expect(parse('in:(a OR b)')).toEqual({ ...noFields, words: 'in:(a OR b)' });
  });

  it('knows the quotation marks of every keyboard', () => {
    expect(build({ ...noFields, from: '„Kofi Mensah“', without: '“old map”' })).toBe('from:"Kofi Mensah" -"old map"');
  });
});

it('takes a size as people write it, and nothing else', () => {
  expect(['10', ' 2.5 ', '2,5', '.5'].map(megabytes)).toEqual([10, 2.5, 2.5, 0.5]);
  expect(['', '0', '-5', '2e3', 'ten', '1.2.3', '5 MB'].map(megabytes).filter((n) => n !== null)).toEqual([]);
});

describe('any query', () => {
  // The same numbers every time, so that a failure can be looked at. Thousands of queries take a while on a busy machine.
  let seed = 7;
  const random = () => (seed = (seed * 1103515245 + 12345) % 2147483648) / 2147483648;
  const pick = <T>(from: readonly T[]): T => from[Math.floor(random() * from.length)]!;
  const some = (from: readonly string[], most: number) => Array.from({ length: Math.floor(random() * (most + 1)) }, () => pick(from)).join(' ');
  const terms = [
    'a', 'b', 'a@x.example', '"a b"', '"b"', 'OR', 'OR', 'or', '-a', '-"a b"', '--a', '(a b)', '(a OR b)', '{a b}', '-(a b)', '-{a b}', 'a,b', "o'neil", 'כהן', 'a"b"',
    'from:a', 'from:"a b"', 'from:"a OR b"', 'from:(a OR b)', 'from:(a b)', '-from:b', 'to:"b"', 'subject:(a OR "a b")', 'subject:OR', 'x:y', 'to:', '-', 'in:b', 'in:"a b"',
    'larger:5M', 'smaller:2.5m', 'smaller:0M', 'larger:10k', 'newer_than:7d', 'has:attachment', 'has:drive', 'is:unread', 'is:starred', 'is:muted',
  ];
  /** Messages about which anything may be true. */
  const facts = ['from', 'to', 'subject', 'x', 'in', 'is', 'has', 'larger', 'smaller', 'newer_than', null].flatMap((op) => ['a', 'b', 'a b', 'a or b', 'or', 'y', 'a@x.example', 'כהן', "o'neil", 'unread', 'starred', 'muted', 'attachment', 'drive', '5m', '2.5m', '7d', '10k'].map((v) => `${op} ${v}`));
  const messages = Array.from({ length: 40 }, () => new Set(facts.filter(() => random() < 0.45)));
  const matches = (query: string) => messages.map((m) => Number(evaluate(query, (op, value) => m.has(`${op} ${value}`)))).join('');

  it('means the same after it went through the form', () => {
    for (let i = 0; i < 4000; i++) {
      // The last word completes an operator that ends without a value, which is not a query yet.
      const query = `${some(terms, 5)} b`;
      expect([query, matches(build(parse(query)))]).toEqual([query, matches(query)]);
    }
  }, 30_000);

  it('finds every field again that was filled in', () => {
    for (let i = 0; i < 4000; i++) {
      const f: Fields = {
        from: pick(['', '', 'dana', 'a@x.example OR b@x.example', '"Kofi Mensah" OR dana', 'x.example']), to: pick(['', '', 'me']), subject: pick(['', '', 'proof print', '"this OR that"', 'a: b']),
        words: pick(['', 'map', 'map "two words"', 'proof OR print', '(a b) c', '{a b}']), without: pick(['', 'draft', '"old version" draft', '(a b)', 'from:kofi']), size: pick(['', '', '5', '2.5']), sizeOp: 'smaller',
        within: pick(['', '', '7d']), older: pick(['', '', '1y']), after: pick(['', '', '2026-01-01']), before: pick(['', '', '2026-12-31']), where: pick(['', '', 'inbox', '"Harbour maps"', '"Read"']), attachment: pick([true, false]), unread: pick([true, false]), starred: pick([true, false]),
      };
      if (!f.size) f.sizeOp = noFields.sizeOp;
      expect(parse(build(f))).toEqual(f);
    }
  }, 30_000);
});

describe('what is in front of the name that was picked', () => {
  it('is everything that did not lead to it', () => {
    const kofi = 'Kofi Mensah kofi.m@harbour.example';
    for (const [typed, stays] of [
      ['kof', ''], ['kofi men', ''], ['men kofi', ''], ['KOFI.M@har', ''], ['kofi ', ''],
      ['chart kofi me', 'chart '], ['chart  is:unread from:kofi', 'chart  is:unread '], ['-(from:kofi m', ''],
      // Found by something else, whatever that was: the last word goes, as with every other suggestion.
      ['chart ko-fi', 'chart '], ['chart xy', 'chart '], ['', ''], ['chart ', 'chart '],
    ] as const) expect(inFront(typed, kofi), typed).toBe(stays);
    expect(inFront('old pro', 'Clients/Old Projects')).toBe('');
    expect(inFront('cold pro', 'Clients/Old Projects')).toBe('cold ');
    expect(inFront('label:zurich', 'Zürich')).toBe('');
    expect(inFront('地図 小明', '王小明 wang@example.com')).toBe('地図 ');
    for (const [typed, stays] of [['chart to:ko', 'chart '], ['chart -to:"kofi me', 'chart '], ['subject:"a b" is:un', 'subject:"a b" '], ['"to be', '"to '], ['', '']] as const) expect(withoutLast(typed), typed).toBe(stays);
  });
});
