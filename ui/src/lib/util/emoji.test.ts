import { describe, expect, it } from 'vitest';
import { findEmoji, moveInGrid, sections } from './emoji';

describe('finding emoji', () => {
  it('has them in groups', () => {
    expect(sections.map((s) => s.name)).toEqual(['Smileys', 'People', 'Animals and nature', 'Food and drink', 'Travel and places', 'Activities', 'Objects', 'Symbols', 'Flags']);
    expect(sections[0]!.items[0]).toMatchObject({ text: '😀', name: 'grinning face' });
    for (const s of sections) for (const e of s.items) { expect(e.text).not.toBe(''); expect(e.name).not.toBe(''); }
  });
  it('finds the beginning of words, and puts names before other words', () => {
    expect(findEmoji('thumbs').map((e) => e.name).slice(0, 2)).toEqual(['thumbs up', 'thumbs down']);
    expect(findEmoji('hea')[0]!.name).toMatch(/hea/);
    expect(findEmoji('LOL').length).toBeGreaterThan(2);
    expect(findEmoji('red heart')[0]).toMatchObject({ name: 'red heart' });
  });
  it('needs all words, and finds nothing for nonsense', () => {
    expect(findEmoji('red zebra')).toEqual([]);
    expect(findEmoji('qqqq')).toEqual([]);
  });
  it('finds one that is pasted', () => {
    expect(findEmoji('🎉').map((e) => e.name)).toEqual(['party popper']);
  });
});

describe('moving through the grid', () => {
  // Two sections: 0 1 2 / 3 4 and 5 6 7 / 8.
  const sizes = [5, 4];
  it('goes to the next and the one before, and stops at both ends', () => {
    expect(moveInGrid(sizes, 4, 'ArrowRight', 3)).toBe(5);
    expect(moveInGrid(sizes, 8, 'ArrowRight', 3)).toBe(8);
    expect(moveInGrid(sizes, 0, 'ArrowLeft', 3)).toBe(0);
  });
  it('keeps the column up and down, as far as the line goes', () => {
    expect(moveInGrid(sizes, 2, 'ArrowDown', 3)).toBe(4);
    expect(moveInGrid(sizes, 3, 'ArrowDown', 3)).toBe(5);
    expect(moveInGrid(sizes, 7, 'ArrowDown', 3)).toBe(8);
    expect(moveInGrid(sizes, 8, 'ArrowDown', 3)).toBe(8);
    expect(moveInGrid(sizes, 6, 'ArrowUp', 3)).toBe(4);
    expect(moveInGrid(sizes, 1, 'ArrowUp', 3)).toBe(1);
  });
  it('has nowhere to go without any', () => {
    expect(moveInGrid([], 0, 'ArrowDown', 3)).toBe(0);
  });
});
