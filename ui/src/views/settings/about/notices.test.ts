import { expect, test } from 'vitest';
import { search, textOf, type Notices } from './notices';

const all: Notices = {
  complete: true, texts: ['Copyright 2020 Ada', 'Permission is hereby granted…', 'Mozilla Public License'],
  packages: [
    { name: 'alpha', version: '1.0.0', licence: 'MIT', source: 'https://x.example/alpha', texts: [0, 1] },
    { name: 'beta-parser', version: '2.1.0', licence: 'MPL-2.0', source: 'https://x.example/beta', texts: [2] },
    { name: 'gamma', version: '0.1.0', licence: 'MIT OR Apache-2.0', source: 'https://x.example/gamma', texts: [], authors: 'Bo, Cy' },
  ],
};

test('the text of a licence is put together from its parts', () => {
  expect(textOf(all, all.packages[0]!)).toBe('Copyright 2020 Ada\n\nPermission is hereby granted…');
  expect(textOf(all, all.packages[2]!)).toBe('This package comes without the text of its licence. It is by Bo, Cy.');
});
test('found by name or licence', () => {
  const names = (typed: string) => search(all, typed).map((p) => p.name);
  expect(names('')).toEqual(['alpha', 'beta-parser', 'gamma']);
  expect(names(' mit ')).toEqual(['alpha', 'gamma']);
  expect(names('PARSER mpl')).toEqual(['beta-parser']);
  expect(names('zeta')).toEqual([]);
});
