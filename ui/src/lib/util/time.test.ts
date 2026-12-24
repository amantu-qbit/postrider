import { describe, expect, it } from 'vitest';
import { fieldTime, firstWeekday, monthGrid, parseTime } from './time';

describe('parseTime', () => {
  it.each([['9', 540], ['9:30', 570], ['930', 570], ['0930', 570], ['21h15', 1275], ['9.30 pm', 1290], ['12am', 0], ['12 pm', 720], ['12:05 a.m.', 5], [' 7p ', 1140], ['00:00', 0], ['23:59', 1439]])('%s', (text, minutes) => {
    expect(parseTime(text)).toBe(minutes);
  });
  it.each(['', 'soon', '25', '24:00', '9:60', '13 pm', '0am', '9:3', '12345', '-1'])('rejects %j', (text) => {
    expect(parseTime(text)).toBeNull();
  });
  it.each([['\u0669:\u0663\u0660', 570], ['\u06f2\u06f1:\u06f1\u06f5', 1275], ['\u096f:\u0966\u096b am', 545]])('reads the figures of other scripts: %s', (text, minutes) => {
    expect(parseTime(text)).toBe(minutes);
  });
  it.each([true, false])('reads what stands in the field (with am and pm: %s)', (twelve) => {
    for (let minutes = 0; minutes < 24 * 60; minutes += 5) expect(parseTime(fieldTime(minutes, twelve))).toBe(minutes);
  });
});

describe('monthGrid', () => {
  it('starts on the first weekday and contains the whole month, whatever the month', () => {
    for (let m = 0; m < 48; m++) {
      for (const first of [0, 1, 6]) {
        const days = monthGrid(2024, m, first);
        const last = new Date(2024, m + 1, 0);
        expect(days[0]!.getDay()).toBe(first);
        expect(days[0]!.getTime()).toBeLessThanOrEqual(new Date(2024, m, 1).getTime());
        expect(days[41]!.getTime()).toBeGreaterThanOrEqual(last.getTime());
      }
    }
  });
});

it('knows where the week starts', () => {
  expect(firstWeekday('en-US')).toBe(0);
  expect(firstWeekday('de-DE')).toBe(1);
  expect(firstWeekday('ar-EG')).toBe(6);
});
