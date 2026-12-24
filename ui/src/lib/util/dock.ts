// How the windows at the bottom of the screen share its width. They never cover each other: what does
// not fit is folded to a title bar, and bars that do not fit go into a menu.
export const MARGIN = 24;
export const GAP = 12;
export const MOST = 3;
const WINDOW = 540;
const NARROW = 420;
const BAR = 240;
const SHORT = 132;
const MENU = 64;

export interface Arrangement {
  /** How many windows can be open side by side, and how wide they are. */
  open: number;
  window: number;
  /** How many title bars are shown, and how wide they are. The rest is in the menu. */
  bars: number;
  bar: number;
}

/** `width` is that of the screen, `open` and `folded` how many windows there are of each kind. */
export function arrange(width: number, open: number, folded: number): Arrangement {
  const space = width - MARGIN - GAP;
  const total = open + folded;
  let n = Math.min(open, MOST);
  // Side by side only at full width and with room for the bars. A single one may be narrower.
  while (n > 1 && n * (WINDOW + GAP) + (total - n) * (SHORT + GAP) - GAP > space) n--;
  const bars = total - n;
  const least = Math.min(NARROW, space - (bars > 0 ? MENU + GAP : 0));
  const window = n === 1 ? Math.min(WINDOW, Math.max(least, space - bars * (SHORT + GAP))) : WINDOW;
  const left = space - n * (window + GAP);
  const fit = Math.floor((left + GAP) / (SHORT + GAP));
  const shown = bars <= fit ? bars : Math.max(0, Math.floor((left - MENU) / (SHORT + GAP)));
  const room = shown === 0 ? BAR : Math.floor((left - (shown < bars ? MENU + GAP : 0) + GAP) / shown) - GAP;
  return { open: n, window, bars: shown, bar: Math.min(BAR, room) };
}
