import { describe, expect, it } from 'vitest';
import { FONTS, firstFont, nextFont, nextSize } from './fonts';

describe('fonts one after the other', () => {
  it('go through the whole list and start again', () => {
    let now = '';
    const seen = FONTS.map(() => (now = nextFont(firstFont(now), 1)));
    expect(new Set(seen).size).toBe(FONTS.length);
    expect(now).toBe('');
    expect(nextFont('', -1)).toBe(FONTS.at(-1)![1]);
  });
  it('take one that is not in the list for the usual one', () => {
    expect(nextFont('Calibri', 1)).toBe(FONTS[1][1]);
  });
});

describe('sizes', () => {
  it('go up and down in steps and stop at the ends', () => {
    expect(nextSize('', 1)).toBe('18px');
    expect(nextSize('18px', 1)).toBe('26px');
    expect(nextSize('26px', 1)).toBe('26px');
    expect(nextSize('18px', -1)).toBe('');
    expect(nextSize('', -1)).toBe('12px');
    expect(nextSize('12px', -1)).toBe('12px');
  });
  it('fit text from elsewhere in between', () => {
    expect(nextSize('11pt', 1)).toBe('18px');
    expect(nextSize('16px', -1)).toBe('');
    expect(nextSize('2em', -1)).toBe('26px');
    expect(nextSize('40px', 1)).toBe('26px');
    expect(nextSize('larger', 1)).toBe('18px');
  });
});
