// The fonts and sizes a text can have. Every font names others that come close to it, for systems
// that do not have it. An empty value is what the recipient usually reads.
import { t } from '$lib/i18n/i18n.svelte';
export const FONTS = [
  // i18n: names, see fontName.
  ['Sans serif', ''], ['Serif', "Georgia, 'Times New Roman', serif"], ['Fixed width', "ui-monospace, 'Cascadia Mono', Consolas, 'Courier New', monospace"],
  ['Arial', 'Arial, Helvetica, sans-serif'], ['Tahoma', 'Tahoma, Verdana, sans-serif'], ['Trebuchet', "'Trebuchet MS', Helvetica, sans-serif"], ['Times', "'Times New Roman', Times, serif"],
] as const;
export const SIZES = [['Small', '12px'], ['Normal', ''], ['Large', '18px'], ['Huge', '26px']] as const;
/** What those are called that have no name of their own. */
export const fontName = (name: string): string => ({ 'Sans serif': t('compose.sansSerif'), Serif: t('compose.serif'), 'Fixed width': t('compose.fixedWidth') } as Record<string, string>)[name] ?? name;
export const sizeName = (name: (typeof SIZES)[number][0]): string => ({ Small: t('compose.sizeSmall'), Normal: t('compose.sizeNormal'), Large: t('compose.sizeLarge'), Huge: t('compose.sizeHuge') })[name];
const USUAL = 14;

/** The font a list of them begins with. */
export const firstFont = (stack: string): string => stack.split(',')[0]!.replace(/['"]/g, '').trim();

/** The next one in the list, and from its end back to its start. */
export function nextFont(now: string, by: 1 | -1): string {
  const at = Math.max(0, FONTS.findIndex(([, stack]) => firstFont(stack) === firstFont(now)));
  return FONTS[(at + by + FONTS.length) % FONTS.length]![1];
}

function pixels(size: string): number {
  const n = parseFloat(size);
  if (Number.isNaN(n)) return USUAL;
  return size.endsWith('pt') ? (n * 4) / 3 : size.endsWith('em') ? n * USUAL : size.endsWith('%') ? (n * USUAL) / 100 : n;
}
/** The next one up or down. Text from elsewhere can have any size, and none is beyond the last. */
export function nextSize(now: string, by: 1 | -1): string {
  const px = pixels(now);
  const sizes = SIZES.map(([, size]) => ({ size, px: pixels(size) }));
  return (by > 0 ? (sizes.find((s) => s.px > px + 0.5) ?? sizes.at(-1)!) : (sizes.findLast((s) => s.px < px - 0.5) ?? sizes[0]!)).size;
}
