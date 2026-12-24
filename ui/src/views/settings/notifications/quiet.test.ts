import { expect, test } from 'vitest';
import { fromField, isQuiet, quietInWords, toField } from './quiet';

const at = (h: number, m = 0) => new Date(2026, 11, 23, h, m);

test('the field and the engine mean the same time', () => {
  for (const [minutes, text] of [[0, '00:00'], [425, '07:05'], [1439, '23:59']] as const) {
    expect(toField(minutes)).toBe(text);
    expect(fromField(text)).toBe(minutes);
  }
  expect(fromField('')).toBeNull();
  // The last minute of a day is 1439. There is no other name for midnight.
  expect(fromField('24:00')).toBeNull();
  // Some browsers add seconds.
  expect(fromField('07:05:00')).toBe(425);
});

test('across midnight', () => {
  const quiet = (h: number, m?: number) => isQuiet(22 * 60, 7 * 60, at(h, m));
  expect([quiet(21, 59), quiet(22), quiet(0), quiet(6, 59), quiet(7), quiet(12)]).toEqual([false, true, true, true, false, false]);
});
test('within a day', () => {
  const quiet = (h: number, m?: number) => isQuiet(12 * 60, 13 * 60 + 30, at(h, m));
  expect([quiet(11, 59), quiet(12), quiet(13, 29), quiet(13, 30)]).toEqual([false, true, true, false]);
});
test('equal times mean never', () => {
  expect(isQuiet(480, 480, at(8))).toBe(false);
});

test('the sentence says when it ends, and whether it is quiet now', () => {
  const night = (h: number) => quietInWords(22 * 60, 7 * 60, at(h));
  expect(night(12)).toMatch(/^Every day from 10:00\sPM until 7:00\sAM the next day there are no notifications/);
  expect(night(12)).not.toContain('now');
  expect(night(23)).toMatch(/It is quiet now, until 7:00\sAM\.$/);
  expect(quietInWords(12 * 60, 13 * 60, at(9))).not.toContain('the next day');
});
