import { describe, expect, it } from 'vitest';
import { day, fileSize, hue, initials, longDay, relative, rowDate } from './format';

const now = new Date(2026, 11, 23, 15, 0).getTime();
const at = (y: number, m: number, d: number, h = 9) => new Date(y, m - 1, d, h).getTime() / 1000;

describe('rowDate', () => {
  it('shows the time only for today, also just after midnight', () => {
    expect(rowDate(at(2026, 12, 23, 0), now)).toMatch(/12:00|00:00|0:00/);
    expect(rowDate(at(2026, 12, 22, 23), now)).toMatch(/22/);
  });
  it('drops the year within the current year', () => {
    expect(rowDate(at(2026, 1, 2), now)).not.toMatch(/26/);
    expect(rowDate(at(2025, 12, 31), now)).toMatch(/25/);
  });
  it('follows the computer to another time zone', () => {
    const home = process.env.TZ;
    const noon = Date.UTC(2026, 11, 23, 12);
    const shown = (zone: string) => {
      process.env.TZ = zone;
      return rowDate(noon / 1000, noon);
    };
    expect(shown('Asia/Tokyo')).toMatch(/^(21|0?9):00/);
    expect(shown('Europe/London')).toMatch(/^12:00/);
    if (home === undefined) delete process.env.TZ;
    else process.env.TZ = home;
  });
});

it('one way of writing a date does not turn into another one', () => {
  const at = new Date(2026, 9, 3, 12);
  const long = longDay(at, false);
  expect(day(at.getTime() / 1000)).toContain('2026');
  expect([longDay(at, false), longDay(at)]).toEqual([long, `${long}, 2026`]);
});

describe('relative', () => {
  it('is empty for old mail', () => expect(relative(at(2026, 11, 1), now)).toBe(''));
  it('handles clocks that are slightly ahead', () => expect(relative(now / 1000 + 20, now)).toBe('now'));
});

describe('fileSize', () => {
  it.each([[0, '0 B'], [999, '999 B'], [1000, '1.0 KB'], [15_400, '15 KB'], [999_400, '999 KB'], [999_600, '1.0 MB'], [26_214_400, '26 MB']])(
    '%i → %s', (n, s) => expect(fileSize(n)).toBe(s));
});

describe('initials', () => {
  it.each([
    ['Ada Lovelace', 'a@x.org', 'AL'], ['Müller, Jörg', 'j@x.org', 'MJ'], ['', 'zoe@x.org', 'Z'],
    ['"Bank" (no reply)', 'b@x.org', 'BR'], ['李 小龙', 'l@x.org', '李小'], ['🚀 Launch', 'r@x.org', 'L'],
  ])('%s', (n, e, want) => expect(initials(n, e)).toBe(want));
});

it('gives a person the same colour regardless of case', () => expect(hue('Ada@X.org')).toBe(hue('ada@x.org')));
