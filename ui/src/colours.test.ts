import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

// Imported, it would be empty: the test runner takes styles out.
const css = readFileSync('src/app.css', 'utf8');

/** The colours of a rule, by name. */
function rule(selector: string): Record<string, string> {
  const at = css.indexOf(`${selector} {`);
  expect(at, selector).toBeGreaterThanOrEqual(0);
  return Object.fromEntries([...css.slice(at, css.indexOf('\n}', at)).matchAll(/--([\w-]+): (#[0-9a-f]{6});/g)].map((m) => [m[1]!, m[2]!]));
}
/** As WCAG 2 defines it. */
function luminance(hex: string): number {
  const [r, g, b] = [1, 3, 5].map((i) => { const c = parseInt(hex.slice(i, i + 2), 16) / 255; return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4; }) as [number, number, number];
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}
function contrast(a: string, b: string): number {
  const [x, y] = [luminance(a), luminance(b)].sort((p, q) => q - p) as [number, number];
  return (x + 0.05) / (y + 0.05);
}

const pages = ['bg', 'surface', 'read', 'raised', 'sunken'];
const states = ['hover', 'selected', 'field'];
const soft = ['soft', 'ok-soft', 'danger-soft', 'warn-soft', 'info-soft'];
/** What is written in which colour on which grounds, and how well it has to stand out. */
const written: [colour: string, grounds: string[], least: number][] = [
  ['text', [...pages, ...states, 'press', ...soft], 7],
  ['text-2', [...pages, ...states, 'press', ...soft], 4.5],
  ['text-3', [...pages, ...states], 4.5],
  ['accent', [...pages, ...states, 'soft'], 4.5],
  ['on-soft', ['soft', 'selected'], 4.5],
  ['on-fill', ['fill', 'fill-hover'], 4.5],
  ['surface', ['danger', 'danger-hover'], 4.5],
  ['danger', [...pages, 'hover', 'danger-soft'], 4.5],
  ['warn', [...pages, 'hover', 'warn-soft'], 4.5],
  ['ok', [...pages, 'hover', 'ok-soft'], 4.5],
  ['info', [...pages, 'hover', 'info-soft'], 4.5],
  // A sign, and the line around a field: no text, but nothing else says what they say.
  ['star', [...pages, 'hover', 'selected'], 3],
  ['line-3', pages, 3],
  ['fill', [...pages, 'hover'], 3],
];

const light = rule(':root');
describe.each([['light', light], ['dark', { ...light, ...rule("[data-theme='dark']") }]] as const)('the colours of the %s theme', (_, colours) => {
  it('stand out from what is behind them', () => {
    const weak = written.flatMap(([colour, grounds, least]) => grounds.map((ground) => ({ on: `${colour} on ${ground}`, is: contrast(colours[colour]!, colours[ground]!), least }))).filter((c) => !(c.is >= c.least));
    expect(weak).toEqual([]);
  });
});
