// What size the pictures of a message have.

/** Pixels in one of these. */
const UNITS: Record<string, number> = { '': 1, px: 1, pt: 4 / 3, pc: 16, in: 96, cm: 96 / 2.54, mm: 96 / 25.4 };
function pixels(size: string | null): number {
  const [, number, unit] = /^\s*(\d*\.?\d+)\s*(px|pt|pc|in|cm|mm)?\s*$/i.exec(size ?? '') ?? [];
  return number === undefined ? 0 : Number(number) * UNITS[(unit ?? '').toLowerCase()]!;
}

/**
 * A picture that is too wide for its place is made smaller, and must not be squeezed then. But what counts is the shape
 * that its sender gave it, not the one it has by nature: a single point often stands for a line, or holds an old design
 * apart, and would become a square as wide as the page.
 */
export function keepShapes(d: Document): void {
  for (const img of d.images) {
    const { style } = img;
    if (style.height && !pixels(style.height)) continue;
    const width = pixels(style.width) || (style.width === 'auto' ? 0 : pixels(img.getAttribute('width')));
    const height = pixels(style.height || img.getAttribute('height'));
    if (!width || !height) continue;
    style.setProperty('aspect-ratio', `${width} / ${height}`);
    style.setProperty('height', 'auto');
  }
}
