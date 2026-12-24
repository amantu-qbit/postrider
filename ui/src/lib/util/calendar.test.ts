import { describe, expect, it } from 'vitest';
import type { RepeatRule } from '$lib/ipc/client';
import { addDays, arrange, dateKey, dayOf, daysOf, fromWall, fromWholeDay, hidden, lanes, minutesOn, reminderText, repeatText, seconds, shownDays, timeOn, toWholeDay, turn, wallIn } from './calendar';

const at = (y: number, m: number, d: number, h = 0, min = 0) => seconds(new Date(y, m - 1, d, h, min));
const timed = (start: number, end: number) => ({ start, end, all_day: false });
const whole = (a: string, b = a) => ({ start: Date.parse(a) / 1000, end: Date.parse(b) / 1000, all_day: true });

describe('dates', () => {
  it('reads what it writes, and nothing that is no date', () => {
    expect(dateKey(dayOf('2026-02-28')!)).toBe('2026-02-28');
    for (const bad of ['', '2026-02-30', '2026-13-01', '26-1-1', '0001-01-01', 'today']) expect(dayOf(bad), bad).toBeNull();
  });
  it('keeps the date of a whole day wherever the computer is', () => {
    const day = Date.UTC(2026, 5, 1) / 1000;
    expect(dateKey(fromWholeDay(day))).toBe('2026-06-01');
    expect(toWholeDay(fromWholeDay(day))).toBe(day);
  });
  it('turns pages without skipping a short month', () => {
    expect(dateKey(turn('month', new Date(2026, 0, 31), 1))).toBe('2026-02-28');
    expect(dateKey(turn('month', new Date(2026, 2, 31), -1))).toBe('2026-02-28');
    expect(dateKey(turn('week', new Date(2026, 11, 30), 1))).toBe('2027-01-06');
  });
  it('shows whole weeks around a month', () => {
    const days = shownDays('month', new Date(2026, 1, 10), 1).map(dateKey);
    expect([days.length, days[0], days.at(-1)]).toEqual([35, '2026-01-26', '2026-03-01']);
    expect(shownDays('month', new Date(2026, 1, 10), 0)).toHaveLength(28);
    expect(shownDays('week', new Date(2026, 1, 1), 1).map(dateKey)[0]).toBe('2026-01-26');
  });
});

describe('where events go', () => {
  it('does not put what ends at midnight on the next day', () => {
    expect(daysOf(timed(at(2026, 3, 1, 22), at(2026, 3, 2))).map(dateKey)).toEqual(['2026-03-01', '2026-03-01']);
    expect(daysOf(timed(at(2026, 3, 1, 22), at(2026, 3, 2, 1))).map(dateKey)).toEqual(['2026-03-01', '2026-03-02']);
    expect(daysOf(timed(at(2026, 3, 2), at(2026, 3, 2))).map(dateKey)).toEqual(['2026-03-02', '2026-03-02']);
  });
  it('counts minutes by the clock on the wall', () => {
    const day = new Date(2026, 2, 29);
    for (const m of [0, 540, 1439]) expect(minutesOn(day, timeOn(day, m))).toBe(m);
    expect(minutesOn(day, at(2026, 3, 28, 23))).toBe(0);
    expect(minutesOn(day, at(2026, 3, 30, 1))).toBe(1440);
  });
  it('puts events that overlap next to each other', () => {
    const day = new Date(2026, 2, 2);
    const e = (from: number, to: number) => timed(at(2026, 3, 2, from), at(2026, 3, 2, to));
    const [a, b, c, d] = [e(9, 12), e(9, 10), e(10, 11), e(14, 15)];
    const placed = arrange(day, [d, c, b, a]);
    const of = (x: object) => { const p = placed.find((q) => q.event === x)!; return [p.column, p.columns, p.span]; };
    expect([a, b, c, d].map(of)).toEqual([[0, 2, 1], [1, 2, 1], [1, 2, 1], [0, 1, 1]]);
  });
  it('never lets two events cover each other', () => {
    const day = new Date(2026, 2, 2);
    let seed = 7;
    const random = (n: number) => (seed = (seed * 48271) % 2147483647) % n;
    for (let round = 0; round < 200; round++) {
      const events = Array.from({ length: 1 + random(12) }, () => { const s = random(1400); return timed(timeOn(day, s), timeOn(day, s + random(300))); });
      const placed = arrange(day, events);
      for (const p of placed) for (const q of placed) {
        if (p === q || p.to <= q.from || q.to <= p.from) continue;
        expect(p.columns).toBe(q.columns);
        expect(p.column + p.span <= q.column || q.column + q.span <= p.column).toBe(true);
      }
    }
  });
  it('gives each event a line of its own in a week, and counts what has no room', () => {
    const week = shownDays('week', new Date(2026, 2, 2), 1);
    const long = whole('2026-02-27', '2026-03-04'), short = whole('2026-03-03'), late = timed(at(2026, 3, 8, 9), at(2026, 3, 9, 9));
    const bars = lanes(week, [late, short, long, whole('2026-03-20')]);
    expect(bars.map((b) => [b.from, b.days, b.lane, b.before, b.after])).toEqual([[0, 3, 0, true, false], [1, 1, 1, false, false], [6, 1, 0, false, true]]);
    expect(hidden(bars, 7, 2)).toEqual([0, 0, 0, 0, 0, 0, 0]);
    expect(hidden(bars, 7, 1)).toEqual([0, 2, 0, 0, 0, 0, 0]);
  });
});

describe('words', () => {
  const rule = (r: Partial<RepeatRule>): RepeatRule => ({ every: 'week', interval: 1, weekdays: [], same_weekday: false, until: null, count: null, ...r });
  it('says how something repeats', () => {
    const tuesday = new Date(2026, 2, 31);
    expect(repeatText(rule({}), tuesday)).toBe('Every week on Tuesday');
    expect(repeatText(rule({ weekdays: [1, 2, 3, 4, 5] }), tuesday)).toBe('Every weekday');
    expect(repeatText(rule({ interval: 2, weekdays: [3, 1], count: 5 }), tuesday)).toBe('Every 2 weeks on Monday and Wednesday, 5 times');
    expect(repeatText(rule({ every: 'month', same_weekday: true }), tuesday)).toBe('Every month on the last Tuesday');
    expect(repeatText(rule({ every: 'day' }), tuesday)).toBe('Every day');
  });
  it('says when there is a reminder', () => {
    expect([0, 10, 60, 1440, 20160, 90, -5].map(reminderText)).toEqual(['When it begins', '10 minutes before', '1 hour before', '1 day before', '2 weeks before', '90 minutes before', '5 minutes after it has begun']);
  });
});

describe('other time zones', () => {
  it('reads their clocks and sets them', () => {
    const noon = Date.UTC(2026, 6, 1, 12) / 1000;
    expect(wallIn(noon, 'America/New_York')).toEqual({ date: '2026-07-01', minutes: 480 });
    for (const zone of ['America/New_York', 'Asia/Kolkata', 'Pacific/Apia', 'UTC']) for (let i = 0; i < 400; i += 13) {
      const t = noon + i * 86400;
      const w = wallIn(t, zone);
      expect(fromWall(w.date, w.minutes, zone)).toBe(t);
    }
  });
  it('has an answer for an hour that is left out, or there twice', () => {
    expect(wallIn(fromWall('2026-03-08', 150, 'America/New_York'), 'America/New_York')).toEqual({ date: '2026-03-08', minutes: 210 });
    expect(fromWall('2026-11-01', 90, 'America/New_York')).toBe(Date.UTC(2026, 10, 1, 5, 30) / 1000);
  });
  it('knows that adding a day is not adding 24 hours', () => expect(addDays(new Date(2026, 2, 28, 9), 1).getHours()).toBe(9));
});
