import { describe, expect, it } from 'vitest';
import { addRecipients, formatRecipient, formatRecipients, isAddress, looksLikeList, objection, parseRecipients } from './recipients';

const a = (email: string, name: string | null = null) => ({ name, email });

describe('parseRecipients', () => {
  it('reads a list as other programs write it', () => {
    expect(parseRecipients('Ann <a@x.org>, b@y.org; "Doe, J" <c@z.org>')).toEqual([a('a@x.org', 'Ann'), a('b@y.org'), a('c@z.org', 'Doe, J')]);
  });
  it('reads one per line, with any line ending, and skips empty ones', () => {
    expect(parseRecipients('a@x.org\r\n\r\nBen B <b@y.org>\rc@z.org\n')).toEqual([a('a@x.org'), a('b@y.org', 'Ben B'), a('c@z.org')]);
  });
  it('reads family names before a comma without quotes', () => {
    expect(parseRecipients('Doe, Jane <j@x.org>; Roe, Rick <r@y.org>')).toEqual([a('j@x.org', 'Doe, Jane'), a('r@y.org', 'Roe, Rick')]);
    expect(parseRecipients('Doe, Jane <j@x.org>, Roe, Rick <r@y.org>')).toEqual([a('j@x.org', 'Doe, Jane'), a('r@y.org', 'Roe, Rick')]);
  });
  it('reads columns of a spreadsheet and addresses with spaces between them', () => {
    expect(parseRecipients('Ann Example\tann@x.org\nBen\tben@y.org')).toEqual([a('ann@x.org', 'Ann Example'), a('ben@y.org', 'Ben')]);
    expect(parseRecipients('a@x.org b@y.org  c@z.org')).toEqual([a('a@x.org'), a('b@y.org'), a('c@z.org')]);
    expect(parseRecipients('Ann <a@x.org> Ben <b@y.org>')).toEqual([a('a@x.org', 'Ann'), a('b@y.org', 'Ben')]);
  });
  it('reads mailto links and names in comments', () => {
    expect(parseRecipients('mailto:ann@x.org?subject=Hi')).toEqual([a('ann@x.org')]);
    expect(parseRecipients('mailto:a%2Bb@x.org,c@y.org')).toEqual([a('a+b@x.org'), a('c@y.org')]);
    expect(parseRecipients('<mailto:ann@x.org>, ann@y.org (Ann)')).toEqual([a('ann@x.org'), a('ann@y.org', 'Ann')]);
  });
  it('reads other brackets, and those that were never closed', () => {
    const jane = [a('jane@x.example', 'Jane Doe')];
    for (const text of ['Jane Doe (jane@x.example)', 'Jane Doe [jane@x.example]', 'Jane Doe [mailto:jane@x.example]', 'Jane Doe <jane@x.example', 'Jane Doe - jane@x.example', '“Jane Doe” <jane@x.example>', '„Jane Doe“ <jane@x.example>', '«Jane Doe» <jane@x.example>', '"Jane Doe <jane@x.example>', 'Jane Doe, jane@x.example', 'Jane Doe <jane@x.example>.']) expect(parseRecipients(text), text).toEqual(jane);
    for (const text of ['[jane@x.example]', '«jane@x.example»', "'jane@x.example'", 'jane@x.example.', 'jane@x.example>', '(jane@x.example)', '"jane@x.example"']) expect(parseRecipients(text), text).toEqual([a('jane@x.example')]);
    expect(parseRecipients('Jane Doe (jane@x.example), Kim')).toEqual([...jane, a('Kim')]);
    expect(parseRecipients('jane@[192.0.2.1]')).toEqual([a('jane@[192.0.2.1]')]);
  });
  it('reads tables, with or without a line that names the columns', () => {
    const both = [a('jane@x.example', 'Jane Doe'), a('john@x.example', 'John Smith')];
    expect(parseRecipients('Jane Doe,jane@x.example\nJohn Smith,john@x.example')).toEqual(both);
    expect(parseRecipients('jane@x.example;Jane Doe\njohn@x.example;John Smith')).toEqual(both);
    expect(parseRecipients('First,Last,Mail,Phone\r\nJane,Doe,jane@x.example,12\r\nJohn,Smith,john@x.example,34\r\n')).toEqual(both);
    expect(parseRecipients('Name\tMail\nJane Doe\tjane@x.example\nJohn Smith\tjohn@x.example')).toEqual(both);
    expect(parseRecipients('"Doe, Jane",jane@x.example\n"Smith, John",john@x.example')).toEqual([a('jane@x.example', 'Doe, Jane'), a('john@x.example', 'Smith, John')]);
    // This is none, for there is somebody in every column.
    expect(parseRecipients('a@x.org, b@x.org\nc@x.org, d@x.org')).toHaveLength(4);
  });
  it('reads lists out of a text', () => {
    expect(parseRecipients('1. jane@x.example\n2. john@x.example')).toEqual([a('jane@x.example'), a('john@x.example')]);
    expect(parseRecipients('• Jane <jane@x.example>\n- john@x.example')).toEqual([a('jane@x.example', 'Jane'), a('john@x.example')]);
    expect(parseRecipients('Jane Doe jane@x.example John Smith john@x.example')).toEqual([a('jane@x.example', 'Jane Doe'), a('john@x.example', 'John Smith')]);
    expect(parseRecipients('please ask jane@x.example or john@x.example.')).toEqual([a('jane@x.example'), a('john@x.example')]);
  });
  it('reads what an input method for Chinese or Japanese writes', () => {
    expect(parseRecipients('jane＠x.example、john@x.example，kim@x.example；lee@x.example')).toEqual([a('jane@x.example'), a('john@x.example'), a('kim@x.example'), a('lee@x.example')]);
    expect(parseRecipients('田中 ＜ｔａｎａｋａ＠例え。テスト＞')).toEqual([a('tanaka@例え.テスト', '田中')]);
    expect(looksLikeList('jane＠x.example')).toBe(true);
  });
  it('keeps the invisible letters that names in some scripts need', () => {
    expect(parseRecipients('\u0639\u0644\u06cc\u200c\u0631\u0636\u0627 <ali@x.example>')).toEqual([a('ali@x.example', '\u0639\u0644\u06cc\u200c\u0631\u0636\u0627')]);
  });
  it('takes groups apart', () => {
    expect(parseRecipients('Team: a@x.org, Ben <b@y.org>;')).toEqual([a('a@x.org'), a('b@y.org', 'Ben')]);
  });
  it('unquotes names, and drops a name that only repeats the address', () => {
    expect(parseRecipients(String.raw`"Ann \"The Ant\" X" <a@x.org>, 'Ben' <b@y.org>, c@z.org <C@z.org>`)).toEqual([a('a@x.org', 'Ann "The Ant" X'), a('b@y.org', 'Ben'), a('C@z.org')]);
  });
  it('works in every script, and removes what cannot be seen', () => {
    expect(parseRecipients('Jürgen Groß <jürgen@müller.example>, 田中 <用户@例え.テスト>')).toEqual([a('jürgen@müller.example', 'Jürgen Groß'), a('用户@例え.テスト', '田中')]);
    expect(parseRecipients('\u202aann@x.org\u202c\u200b')).toEqual([a('ann@x.org')]);
  });
  it('lowers the case after the @ only', () => {
    expect(parseRecipients('Ann.B@X.ORG')).toEqual([a('Ann.B@x.org')]);
  });
  it('never loses what it does not understand', () => {
    expect(parseRecipients('Ann, b@y.org')).toEqual([a('Ann'), a('b@y.org')]);
    expect(parseRecipients('Ann <>')).toEqual([a('', 'Ann')]);
    expect(parseRecipients('"Ann <a@x.org>, b@y.org').map((x) => x.email)).toEqual(['a@x.org', 'b@y.org']);
  });
  it('takes long lists without slowing down', () => {
    const list = Array.from({ length: 5000 }, (_, i) => `"Person, ${i}" <p${i}@x.org>`).join(', ');
    // Only the time of the processor: what else keeps the computer busy does not count.
    const start = process.cpuUsage();
    expect(parseRecipients(list)).toHaveLength(5000);
    expect(parseRecipients('<'.repeat(20_000)).length).toBeGreaterThan(0);
    expect(process.cpuUsage(start).user / 1000).toBeLessThan(1500);
  });
});

describe('objection', () => {
  it('accepts what can be delivered', () => {
    for (const e of ['a@x.org', 'a+b.c_d@sub.x-y.org', "o'neil@x.org", 'jürgen@müller.example', '用户@例え.テスト', '"a b"@x.org', 'x@[192.0.2.1]', 'a@xn--mller-kva.example', 'पता@उदाहरण.भारत']) expect(objection(e), e).toBeNull();
  });
  it('says what is wrong with the rest', () => {
    const cases: [string, RegExp][] = [['ann', /no @/], ['@x.org', /nothing before/], ['ann@', /nothing after/], ['ann b@x.org', /space/], ['a@b@x.org', /more than one @/], ['ann@example', /missing at the end/], ['a@x..org', /cannot be/], ['a@-x.org', /cannot be/], ['a@x.123', /cannot be/], ['a,b@x.org', /not allowed/], ['', /no address/]];
    for (const [e, why] of cases) { expect(objection(e), e).toMatch(why); expect(isAddress(e)).toBe(false); }
    expect(objection(`${'a'.repeat(65)}@x.org`)).toMatch(/too long/);
  });
});

describe('writing recipients', () => {
  it('is read back as the same', () => {
    const list = [a('a@x.org'), a('c@z.org', 'Doe, J'), a('q@z.org', 'Ann "The Ant" \\ X'), a('j@x.org', "'quoted'"), a('b@y.org', 'Ben')];
    expect(parseRecipients(formatRecipients(list))).toEqual(list);
    expect(formatRecipient(a('b@y.org', 'Ben B'))).toBe('Ben B <b@y.org>');
    expect(formatRecipient(a('c@z.org', 'Doe, J'))).toBe('"Doe, J" <c@z.org>');
  });
});

it('adds nobody twice, wherever the new ones go', () => {
  const list = [a('a@x.org'), a('b@y.org', 'Ben')];
  expect(addRecipients(list, [a('A@x.org', 'Ann'), a('c@z.org')])).toEqual([a('a@x.org', 'Ann'), a('b@y.org', 'Ben'), a('c@z.org')]);
  expect(addRecipients(list, [a('c@z.org'), a('d@z.org')], 0).map((x) => x.email)).toEqual(['c@z.org', 'd@z.org', 'a@x.org', 'b@y.org']);
});
it('tells a list from a word', () => {
  expect(looksLikeList('ann')).toBe(false);
  expect(looksLikeList('Ann @ work')).toBe(false);
  expect(looksLikeList('ann@x.org')).toBe(true);
});
