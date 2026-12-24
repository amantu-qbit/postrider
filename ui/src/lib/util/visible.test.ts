import { expect, it } from 'vitest';
import { briefly, called, visible } from './visible';

it('leaves out what turns the text after it around', () => {
  expect(visible('Union \u202e)deifirev(')).toBe('Union )deifirev(');
  expect(visible('Zoë 🧑‍🔧 ليلى')).toBe('Zoë 🧑‍🔧 ليلى');
});
it('calls people by their name, and by their address if they have none to show', () => {
  expect(called({ name: ' Hanna ', email: 'h@x.example' })).toBe('Hanna');
  expect(called({ name: null, email: 'h@x.example' })).toBe('h@x.example');
  expect(called({ name: '\u202e\u200b', email: 'h@x.example' })).toBe('h@x.example');
  expect(called({ name: null, email: '' })).toBe('Unknown sender');
});
it('calls them by one word where there are several', () => {
  const brief = (name: string | null) => briefly({ name, email: 'ada@x.example' });
  for (const [name, expected] of [
    ['Ada Lovelace', 'Ada'], ['Lovelace, Ada', 'Ada'], ['Lovelace, Ada King', 'Ada'], ['Dr. Ada Lovelace', 'Ada'], ['ليلى حداد', 'ليلى'], ['山田 太郎', '山田'], ['Ada', 'Ada'],
    ['The Morning Post', 'The Morning Post'], ['Guest, 5', 'Guest, 5'], ['A. B.', 'A. B.'], ['ada@x.example', 'ada@x.example'], ['Lovelace,', 'Lovelace,'],
    [null, 'ada'], [' \u200b', 'ada'],
  ] as const) expect(brief(name), String(name)).toBe(expected);
  expect(briefly({ name: null, email: '' })).toBe('Unknown sender');
});
