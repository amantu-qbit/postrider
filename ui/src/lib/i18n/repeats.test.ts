import { expect, it } from 'vitest';
import { engine } from './engine';
import { language } from './i18n.svelte';

it('when something happens again is said as the language does it', async () => {
  const said = ['Annually on March 15', 'Weekly on Monday, Tuesday and Friday', 'Monthly on days 1 and 15'];
  await language.use('de');
  expect(said.map(engine)).toEqual(['Jährlich am 15. März', 'Wöchentlich am Montag, Dienstag und Freitag', 'Monatlich an den Tagen 1 und 15']);
  expect(engine('Annually on March and June 15')).toBe('Jährlich am 15. März und 15. Juni');
  expect(engine('Weekly on Monday, until Dec 31, 2025')).toBe('Wöchentlich am Montag, bis 31.12.2025');
  expect(engine('Weekly on Monday and Friday, 5 times')).toBe('Wöchentlich am Montag und Freitag, 5-mal');
  await language.use('ja');
  expect(engine(said[0]!)).toContain('3月15日');
  await language.use('pl');
  expect(engine('Monthly on the first Wednesday')).toBe('Co miesiąc w pierwszą środę');
  // Somebody's own words are not touched.
  expect(engine('Salt and pepper')).toBe('Salt and pepper');
  await language.use('en');
  expect(engine(said[0]!)).toBe(said[0]);
});
