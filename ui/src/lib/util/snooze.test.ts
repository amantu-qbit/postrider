import { expect, it } from 'vitest';
import { suggestions } from './snooze';

it('only suggests distinct times in the future, at any hour of any day of the year', () => {
  for (let h = 0; h < 24 * 366; h += 5) {
    const now = new Date(2028, 0, 1, h, 30).getTime();
    for (const purpose of ['snooze', 'send'] as const) {
      const s = suggestions(now, purpose);
      expect(s.length).toBeGreaterThan(0);
      expect(s.every((x) => x.at * 1000 > now)).toBe(true);
      expect(new Set(s.map((x) => x.at)).size).toBe(s.length);
      expect(new Set(s.map((x) => x.label)).size).toBe(s.length);
    }
  }
});
