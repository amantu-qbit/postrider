// Where somebody can write has to be visible to people who see little contrast (WCAG 1.4.11): the line around a
// field stands out from the field, and from what the field is on.
import type { Page } from '@playwright/test';
import { compose } from './composer';
import { expect, open, test } from './demo';

const button = (page: Page, name: string) => page.getByRole('button', { name, exact: true });

/** The fields on the screen that have a line around them, and those whose line is weaker than 3 : 1. */
const edges = (page: Page) => page.evaluate(() => {
  const luminance = (colour: string) => {
    const [r, g, b] = colour.match(/[\d.]+/g)!.slice(0, 3).map((v) => Number(v) / 255).map((c) => (c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4)) as [number, number, number];
    return 0.2126 * r + 0.7152 * g + 0.0722 * b;
  };
  const contrast = (a: string, b: string) => { const [x, y] = [luminance(a), luminance(b)].sort((p, q) => q - p) as [number, number]; return (x + 0.05) / (y + 0.05); };
  const ground = (e: Element | null): string => {
    for (let at = e; at; at = at.parentElement) { const c = getComputedStyle(at).backgroundColor; if (!/^rgba\(.*, 0\)$/.test(c)) return c; }
    return 'rgb(255, 255, 255)';
  };
  const fields = [...document.querySelectorAll('input:not([type=checkbox], [type=radio]), select, textarea, [contenteditable=true]')]
    // The line around a text with buttons for its formats goes around both.
    .map((e) => (e.matches('[contenteditable]') ? e.closest('.box') : e))
    .filter((e): e is Element => e !== null && e.checkVisibility() && parseFloat(getComputedStyle(e).borderTopWidth) > 0);
  const weak = fields.flatMap((e) => {
    const line = getComputedStyle(e).borderTopColor;
    const least = Math.min(contrast(line, ground(e)), contrast(line, ground(e.parentElement)));
    return least >= 3 ? [] : [`${e.getAttribute('aria-label') ?? (e as HTMLInputElement).labels?.[0]?.textContent ?? e.className}: ${least.toFixed(2)}`];
  });
  return { count: fields.length, weak };
});

for (const colorScheme of ['light', 'dark'] as const) {
  test(`fields can be seen in the ${colorScheme} theme`, async ({ mail }) => {
    await mail.emulateMedia({ colorScheme });
    const see = async (least: number) => {
      await expect.poll(async () => (await edges(mail)).count).toBeGreaterThanOrEqual(least);
      expect((await edges(mail)).weak).toEqual([]);
    };
    await open(mail, '?still#/settings/general');
    await see(2);
    await open(mail, '?still#/settings/filters');
    await button(mail, 'New filter').click();
    await see(7);
    await open(mail, '?still#/settings/compose');
    await button(mail, 'New template').click();
    await see(2);
    await open(mail, '?still#/settings/contacts');
    await button(mail, 'New contact').click();
    await see(3);
    await open(mail, '?still#/add-account');
    await see(1);
    await mail.getByRole('button', { name: /^Choose the servers yourself/ }).click();
    await see(5);
    await open(mail, '?still#/inbox');
    await button(mail, 'Search options').click();
    await see(5);
    await mail.keyboard.press('Escape');
    await compose(mail);
    await mail.keyboard.press('Control+Shift+Digit2');
    await expect(mail.getByRole('combobox', { name: 'Search emoji' })).toBeFocused();
    await see(1);
  });
}
