import { afterEach, describe, expect, it } from 'vitest';
import { engine } from './engine';
import { fill, language, number, t } from './i18n.svelte';
import { best, ownName, regional, rightToLeft } from './languages';
import { lengthen } from './pseudo';
import { split } from './rich';

afterEach(() => language.use('en'));

describe('which language', () => {
  const all = ['de', 'fr', 'nb', 'pt-BR', 'pt-PT', 'zh-Hans', 'zh-Hant'];
  it.each([
    [['de-AT', 'en'], 'de'], [['en-GB', 'de'], 'en'], [['xx', 'fr'], 'fr'], [['ja'], 'en'], [[], 'en'], [['no'], 'nb'],
    [['zh-TW'], 'zh-Hant'], [['zh-CN'], 'zh-Hans'], [['zh'], 'zh-Hans'], [['pt'], 'pt-BR'], [['pt-PT'], 'pt-PT'], [['pt-AO'], 'pt-BR'], [['not a tag!', 'de'], 'de'],
  ])('%j gets %s', (wishes, tag) => expect(best(wishes, all)).toBe(tag));
  it('dates and numbers are those of where the user lives', () => {
    expect(regional('de', ['en', 'de-CH'])).toBe('de-CH');
    expect(regional('en', ['de-DE'])).toBe('en-DE');
    expect(regional('pt-BR', ['de-DE'])).toBe('pt-BR');
    expect(regional('en', [])).toBe('en');
  });
  it('calls each by its own name', () => expect([ownName('de'), ownName('fr'), ownName('ja')]).toEqual(['Deutsch', 'Français', '日本語']));
  it('knows which are written from right to left', () => expect(['ar', 'he', 'fa', 'ur', 'de', 'zh-Hans'].map(rightToLeft)).toEqual([true, true, true, true, false, false]));
});

it('fills in values, numbers as the language writes them', () => {
  expect(fill('{a} of {b}, {c}{none}', { a: 1234, b: '1234', none: null })).toBe('1,234 of 1234, {c}');
  expect(t('size.b', { count: 12 })).toBe('12 B');
  expect(number(1234567)).toBe('1,234,567');
});

it('changes at once, and says so to the browser', async () => {
  const text = () => t('size.b', { count: 1 });
  expect(text()).toBe('1 B');
  await language.use('qps-rtl');
  expect(text()).toBe('[1 Ɓ ~~~]');
  expect(document.documentElement.dir).toBe('rtl');
  await language.use('en');
  expect(text()).toBe('1 B');
  expect(document.documentElement.dir).toBe('ltr');
});
it('the last choice wins, whatever loads first', async () => {
  const slow = language.use('qps');
  await language.use('en');
  await slow;
  expect(language.tag).toBe('en');
});

describe('markup', () => {
  it('is told apart from text', () => {
    expect(split('As <b>{email}</b>. <link>Change</link>')).toEqual([
      { tag: null, text: 'As ' }, { tag: 'b', text: '{email}' }, { tag: null, text: '. ' }, { tag: 'link', text: 'Change' },
    ]);
    expect(split('1 < 2 <br> </b>')).toEqual([{ tag: null, text: '1 < 2 <br> </b>' }]);
  });
});
it('the pseudo language leaves placeholders and tags alone', () => expect(lengthen('To <b>{email}</b> now')).toBe('[Ţö <b>{email}</b> ñöŵ ~~~]'));

describe('what the engine says', () => {
  const said = (texts: Record<string, string>, text: string) => { language.engine = texts; const out = engine(text); language.engine = {}; return out; };
  const de = { 'The local database is damaged': 'Die Datenbank ist beschädigt', '{host} did not answer: {why}': '{why} ({host})', '{a}: {b}': '{b}–{a}', 'timed out': 'zu langsam', 'Try again.': 'Noch einmal.', 'It is gone.': 'Es ist weg.' };
  it.each([
    ['The local database is damaged', 'Die Datenbank ist beschädigt'],
    ['mail.example.com did not answer: timed out', 'zu langsam (mail.example.com)'],
    ['It is gone. Try again.', 'Es ist weg. Noch einmal.'],
    ['Something else', 'Something else'], ['', ''],
  ])('%s', (text, wanted) => expect(said(de, text)).toBe(wanted));
  it('is left alone in English', () => expect(engine('timed out')).toBe('timed out'));
});
