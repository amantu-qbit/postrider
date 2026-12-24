import { describe, expect, it } from 'vitest';
import { arrange, GAP, MARGIN } from './dock';

describe('arrange', () => {
  it('puts up to three windows next to each other where there is room', () => {
    expect(arrange(1920, 1, 0)).toMatchObject({ open: 1, window: 540 });
    expect(arrange(1920, 3, 0)).toMatchObject({ open: 3, window: 540, bars: 0 });
    expect(arrange(2600, 5, 0)).toMatchObject({ open: 3, bars: 2, bar: 240 });
  });
  it('folds instead of covering', () => {
    expect(arrange(1280, 2, 0)).toMatchObject({ open: 2, bars: 0 });
    expect(arrange(1280, 3, 0)).toMatchObject({ open: 2, bars: 1 });
    expect(arrange(760, 2, 0)).toMatchObject({ open: 1, bars: 1 });
  });
  it('never needs more than there is', () => {
    for (let width = 460; width < 4000; width += 37) for (let open = 0; open < 6; open++) for (let folded = 0; folded < 7; folded++) {
      const a = arrange(width, open, folded);
      const all = open + folded;
      const used = MARGIN + a.open * (a.window + GAP) + a.bars * (a.bar + GAP) + (a.open + a.bars < all ? 64 : 0);
      expect(used, `${width} ${open} ${folded} ${JSON.stringify(a)}`).toBeLessThanOrEqual(width);
      if (open > 0) expect(a.open).toBeGreaterThan(0);
      if (a.bars > 0) expect(a.bar).toBeGreaterThanOrEqual(132);
    }
  });
});
