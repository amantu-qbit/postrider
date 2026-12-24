import { describe, expect, it } from 'vitest';
import type { EventFields, Repeat } from '$lib/ipc/client';
import { here, seconds } from './calendar';
import { fromForm, moveStart, sameRepeat, toForm } from './event-form';

const at = (h: number, m = 0, d = 3) => seconds(new Date(2026, 2, d, h, m));
const event = (change: Partial<EventFields> = {}): EventFields => ({
  title: 'Dentist', location: '', description: '', url: '', start: at(9), end: at(10, 30), all_day: false, zone: here(),
  repeat: { type: 'never' }, reminders: [10], busy: true, private: false, ...change,
});
const rule = (change: object = {}): Repeat => ({ type: 'rule', every: 'week', interval: 1, weekdays: [], same_weekday: false, until: null, count: null, ...change }) as Repeat;

describe('the form for an event', () => {
  it('gives back what was put in', () => {
    const day = Date.UTC(2026, 2, 3) / 1000;
    for (const e of [
      event(), event({ zone: null }), event({ start: day, end: day + 86400, all_day: true, zone: null }), event({ zone: 'Asia/Tokyo' }),
      event({ repeat: rule({ weekdays: [2, 4], until: day + 30 * 86400 }) }), event({ repeat: rule({ every: 'month', same_weekday: true, count: 4 }) }), event({ repeat: { type: 'other', text: 'x' } }),
    ]) expect(fromForm(toForm(e), e.repeat)).toEqual({ fields: e, errors: {} });
  });
  it('moves the end along with the beginning', () => {
    const f = toForm(event());
    expect(moveStart(f, { from_time: '23:00' })).toMatchObject({ from: '2026-03-03', to: '2026-03-04', to_time: '00:30' });
    expect(moveStart(f, { from: '2026-02-28' })).toMatchObject({ to: '2026-02-28', to_time: '10:30' });
    // Half a date, while it is being typed.
    expect(moveStart(f, { from: '' })).toMatchObject({ to: '2026-03-03' });
  });
  it('takes the hour from the clock in the time zone of the event', () => {
    const f = { ...toForm(event()), zone: 'America/New_York', from_time: '09:00', to_time: '09:00' };
    expect(fromForm(f, { type: 'never' }).fields!.start).toBe(Date.UTC(2026, 2, 3, 14) / 1000);
  });
  it('says what is wrong, at the field where it is', () => {
    const f = toForm(event());
    const wrong = (change: object) => fromForm({ ...f, ...change }, { type: 'never' });
    expect(wrong({ to_time: '08:00' })).toEqual({ fields: null, errors: { to_time: 'It ends before it begins.' } });
    expect(Object.keys(wrong({ to: '2026-03-01' }).errors)).toEqual(['to']);
    expect(Object.keys(wrong({ from: '', to_time: '' }).errors)).toEqual(['from', 'to_time']);
    expect(Object.keys(wrong({ repeat: 'week', interval: '0', ends: 'until', until: '2026-01-01' }).errors)).toEqual(['interval', 'until']);
    expect(Object.keys(wrong({ url: 'javascript:alert(1)' }).errors)).toEqual(['url']);
    expect(wrong({ url: 'example.com/room' }).fields!.url).toBe('https://example.com/room');
  });
  it('knows whether a rule has been changed', () => {
    expect(sameRepeat(rule(), rule({ weekdays: [2] }), 2)).toBe(true);
    expect(sameRepeat(rule(), rule({ weekdays: [3] }), 2)).toBe(false);
    expect(sameRepeat(rule(), { type: 'never' }, 2)).toBe(false);
  });
});
