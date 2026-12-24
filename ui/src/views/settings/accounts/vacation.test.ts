import type { Vacation } from '$lib/ipc/client';
import { describe, expect, it } from 'vitest';
import { checkDates, datesOf, dayOf, endOf, lastDayOf, startOf, weekAfter, whenActive } from './vacation';

const at = (y: number, m: number, d: number, h = 0, min = 0, s = 0) => new Date(y, m - 1, d, h, min, s).getTime() / 1000;
const NOW = at(2026, 12, 23, 9) * 1000;
const v = (from: number | null, until: number | null): Vacation => ({ enabled: true, from, until, subject: '', message: '', contacts_only: false });

describe('days', () => {
  it('begin and end at local midnight', () => {
    expect(startOf('2026-12-24')).toBe(at(2026, 12, 24));
    expect(endOf('2026-12-31')).toBe(at(2027, 1, 1) - 1);
    expect(startOf('')).toBeNull();
    expect(endOf('24.12.2026')).toBeNull();
  });
  it('come back as they were entered, also across a change of the clock', () => {
    for (const day of ['2026-12-24', '2027-02-28', '2028-02-29', '2027-03-28', '2027-10-31', '2027-03-14']) {
      expect(dayOf(startOf(day)!)).toBe(day);
      expect(lastDayOf(endOf(day)!)).toBe(day);
    }
  });
  it('are counted across the end of a year', () => {
    expect(weekAfter('2026-12-28')).toBe('2027-01-04');
    expect(weekAfter('')).toBe('');
  });
  it('understand an absence that another program ended at midnight', () => {
    expect(datesOf(v(at(2026, 12, 24), at(2027, 1, 3)))).toEqual({ first: '2026-12-24', last: '2027-01-02' });
    expect(datesOf(v(null, null))).toEqual({ first: '', last: '' });
  });
});

describe('whenActive', () => {
  const say = (first: string, last: string, on = true) => whenActive(on, { first, last }, NOW);
  it('says what will happen', () => {
    expect(say('2026-12-24', '2027-01-02', false)).toMatch(/^Off/);
    expect(say('', '')).toBe('On now, until you switch it off.');
    expect(say('2026-12-20', '')).toBe('On now, until you switch it off.');
    expect(say('2026-12-23', '')).toBe('On now, until you switch it off.');
  });
  it('names the days, with the year when it is another one', () => {
    const s = say('2026-12-24', '2027-01-02');
    expect(s).toMatch(/^Starts on Thursday.*December.* and ends after Saturday.*January.*2027\.$/);
    expect(s).not.toMatch(/2026/);
    expect(say('2026-12-20', '2026-12-23')).toMatch(/^On now, until the end of Wednesday/);
    expect(say('2026-12-28', '')).toMatch(/^Starts on Monday.*until you switch it off\.$/);
  });
  it('notices that it is over', () => expect(say('2026-12-01', '2026-12-22')).toMatch(/^Over since the end of Tuesday/));
});

it('finds dates that make no sense', () => {
  const check = (first: string, last: string) => checkDates({ first, last }, NOW);
  expect(check('2026-12-24', '2026-12-23')).toMatch(/before the first/);
  expect(check('', '2026-12-22')).toMatch(/over/);
  for (const [first, last] of [['', ''], ['2026-12-24', ''], ['2026-12-24', '2026-12-24'], ['', '2026-12-23']] as const) expect(check(first, last)).toBeNull();
});
