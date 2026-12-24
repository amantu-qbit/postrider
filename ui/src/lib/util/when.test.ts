import { describe, expect, it } from 'vitest';
import { anyTime, describeWhen, spans } from './when';

describe('the time a search is about', () => {
  it('has the words of the menu where it is one of its choices', () => {
    expect(spans.map((s) => describeWhen(s.when))).toEqual(spans.map((s) => s.label));
  });
  it('is said in words also if it was typed', () => {
    expect(describeWhen({ ...anyTime, within: '3w' })).toBe('Past 3 weeks');
    expect(describeWhen({ ...anyTime, within: '1w' })).toBe('Past week');
    expect(describeWhen({ ...anyTime, older: '1m' })).toBe('Older than a month');
    expect(describeWhen({ ...anyTime, older: '1m', within: '2m' })).toBe('Past 2 months, Older than a month');
  });
  it('names days the way the user writes them', () => {
    const day = (y: number, m: number, d: number) => new Intl.DateTimeFormat(undefined, { dateStyle: 'medium' }).format(new Date(y, m - 1, d));
    expect(describeWhen({ ...anyTime, after: '2026-12-01' })).toBe(`Since ${day(2026, 12, 1)}`);
    expect(describeWhen({ ...anyTime, before: '2026-02-28' })).toBe(`Until ${day(2026, 2, 28)}`);
    expect(describeWhen({ ...anyTime, after: '2026-12-01', before: '2026-12-01' })).toBe(day(2026, 12, 1));
    const range = describeWhen({ ...anyTime, after: '2026-12-01', before: '2027-01-05' });
    for (const part of ['2026', '2027', '5']) expect(range).toContain(part);
    // Nothing can be found with these, and that has to be seen.
    expect(describeWhen({ ...anyTime, after: '2026-12-05', before: '2026-12-01' })).toBe(`Since ${day(2026, 12, 5)}, Until ${day(2026, 12, 1)}`);
  });
});
