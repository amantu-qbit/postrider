import { describe, expect, it } from 'vitest';
import { evaluate } from './search';

const mail: Record<string, string> = { from: 'dana whitlock dana@oldharbour.example', subject: 'contract for the archive project', text: 'third draft attached' };
const matches = (query: string) => evaluate(query, (op, value) => (op ? (mail[op] ?? '') : Object.values(mail).join(' ')).includes(value));

describe('the search of the demo', () => {
  it('needs every word, and none of those with a minus', () => {
    expect(matches('from:dana draft')).toBe(true);
    expect(matches('from:dana invoice')).toBe(false);
    expect(matches('draft -invoice')).toBe(true);
    expect(matches('draft -subject:"archive project"')).toBe(false);
    expect(matches('')).toBe(true);
  });
  it('knows alternatives and groups', () => {
    expect(matches('from:(kofi OR dana)')).toBe(true);
    expect(matches('from:(kofi OR amara)')).toBe(false);
    expect(matches('from:kofi OR from:dana subject:contract')).toBe(true);
    expect(matches('from:kofi OR from:dana subject:invoice')).toBe(false);
    expect(matches('{invoice draft}')).toBe(true);
    expect(matches('-{invoice receipt} draft')).toBe(true);
    expect(matches('-(third draft)')).toBe(false);
  });
});
