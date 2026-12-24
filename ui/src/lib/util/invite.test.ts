import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import type { Message } from '$lib/ipc/client';
import { laterWord, when } from './invite';

const utc = (s: string) => Date.parse(s) / 1000;
const zone = process.env.TZ;
afterEach(() => { process.env.TZ = zone; });

describe.each(['America/Los_Angeles', 'Pacific/Auckland', 'UTC'])('in %s', (tz) => {
  beforeEach(() => { process.env.TZ = tz; });

  it('shows whole days on the day they are meant', () => {
    const w = when({ start: utc('2026-12-24T00:00Z'), end: utc('2026-12-26T00:00Z'), all_day: true, recurrence: null }, Date.UTC(2026, 11, 1));
    expect(w.start.getDate()).toBe(24);
    expect(w.text).toMatch(/24.*26/);
    expect(w.over).toBe(false);
  });
  it('is over only when the last day has ended here', () => {
    const e = { start: utc('2026-12-24T00:00Z'), end: null, all_day: true, recurrence: null };
    expect(when(e, new Date(2026, 11, 24, 23, 59).getTime()).over).toBe(false);
    expect(when(e, new Date(2026, 11, 25, 0, 0).getTime()).over).toBe(true);
  });
});
it('names the second day of an event past midnight', () => {
  process.env.TZ = 'UTC';
  expect(when({ start: utc('2026-12-31T21:00Z'), end: utc('2027-01-01T02:00Z'), all_day: false, recurrence: null }).text).toMatch(/2026.*2027/);
});
it('is never over if it comes back', () => {
  process.env.TZ = 'UTC';
  const e = { start: utc('2026-01-05T09:00Z'), end: utc('2026-01-05T10:00Z'), all_day: false, recurrence: 'Weekly on Monday' };
  const w = when(e, Date.parse('2026-12-01T00:00Z'));
  expect(w.over).toBe(false);
  expect(w.text).toMatch(/^Weekly on Monday, since .*2026/);
  expect(when(e, Date.parse('2026-01-01T00:00Z')).text).toMatch(/^Weekly on Monday, from /);
  expect(when({ ...e, recurrence: null }, Date.parse('2026-12-01T00:00Z')).over).toBe(true);
});

describe('what the organiser has written about an event since then', () => {
  const ines = { name: 'Ines', email: 'ines@harbour.example' };
  const letter = (method: string, change: Partial<Message> = {}, uid = 'regatta') =>
    ({ from: ines, also_from: [], warnings: [], invite: { method, uid, organizer: ines }, ...change }) as unknown as Message;

  it('is the last word, whether it was changed or called off', () => {
    const all = [letter('REQUEST'), letter('request'), letter('CANCEL')];
    expect(all.map((m) => laterWord(m, all))).toEqual([all[2], all[2], null]);
    expect(laterWord(all[0]!, all.slice(0, 2))).toBe(all[1]);
  });
  it('is nothing about another event, no answer of a guest, and nothing before it', () => {
    const [first, ...rest] = [letter('REQUEST'), letter('REQUEST', {}, 'other'), letter('REPLY', { from: { name: null, email: 'kofi@harbour.example' } }), letter('REPLY')];
    expect(laterWord(first!, [first!, ...rest])).toBeNull();
    expect(laterWord(first!, [...rest, letter('REQUEST'), first!])).toBeNull();
    // Without a name nobody can tell which event is meant.
    const nameless = [letter('REQUEST', {}, ''), letter('CANCEL', {}, '')];
    expect(laterWord(nameless[0]!, nameless)).toBeNull();
  });
  it('is nothing that somebody else says about it', () => {
    const first = letter('REQUEST');
    const others = [letter('CANCEL', { from: { name: 'Ines', email: 'ines@harb0ur.example' } }), letter('CANCEL', { warnings: [{ type: 'forged_sender' }] })];
    for (const m of others) expect(laterWord(first, [first, m])).toBeNull();
    const secretary = letter('CANCEL', { from: { name: null, email: 'office@harbour.example' }, also_from: [{ name: null, email: 'Ines@Harbour.example' }] });
    expect(laterWord(first, [first, secretary])).toBe(secretary);
  });
});
