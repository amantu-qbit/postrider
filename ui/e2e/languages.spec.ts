// A language nobody speaks, made out of the English texts: longer, with accents, between brackets (src/lib/i18n/pseudo.ts).
// Whatever is still plain English in it is missing in the catalogue, and whatever has no room will have none in German.
import type { Locator, Page } from '@playwright/test';
import engine from '../src/lib/i18n/engine/en.json' with { type: 'json' };
import en from '../src/lib/i18n/en.json' with { type: 'json' };
import { expect, open as go, rpc, test } from './demo';

/** The language is one of the settings, and what a locked program remembers. */
async function speak(page: Page, tag: string): Promise<(at: string) => Promise<void>> {
  await page.goto('./?still');
  await page.evaluate((t) => localStorage.setItem('postrider.language', t), tag);
  return (at) => go(page, at.replace('?still', `?still&language=${tag}`));
}

/** English that is no mail and no name: texts of the catalogues that have words in them. */
const texts = [...Object.values(en).flatMap((t) => (typeof t === 'string' ? [t] : Object.values(t))), ...Object.keys(engine)]
  .map((t) => t.replace(/<\/?\w+>/g, '')).filter((t) => /[a-z]{2}/.test(t));
const plain = texts.filter((t) => !t.includes('{'));
/** With a value in them, only those that say something by themselves. */
const patterns = texts.filter((t) => t.includes('{') && t.replace(/\{\w+\}/g, '').replace(/[^a-z]/gi, '').length > 9);

/** Everything on screen that is still in English, and everything that does not fit. */
async function flaws(page: Page): Promise<string[]> {
  return page.evaluate(([known, templates]) => {
    const words = new Set(known);
    const forms = templates.map((t) => new RegExp(`^${t.split(/\{\w+\}/).map((p) => p.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')).join('.+')}$`, 's'));
    // A label of the demo that happens to be called like something else, and what Intl says, which does not speak this language.
    const names = new Set(['Code', 'Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday', 'Sunday']);
    const isEnglish = (s: string) => words.has(s) || forms.some((f) => f.test(s));
    const found = new Set<string>();
    const shown = (e: Element) => e.checkVisibility({ opacityProperty: true, visibilityProperty: true }) && !e.closest('[inert]');
    const where = (e: Element) => { const at = e.closest('[class]') ?? e; return `${e.localName}${at.className && typeof at.className === 'string' ? `.${at.className.split(' ')[0]}` : ''}`; };
    // Names and subjects of the demo, and folders whose names come from the server.
    const isData = (e: Element) => !!e.closest('[role=row] .text, [role=row] .who, .snippet, .subject, iframe, pre, kbd, .mono, [contenteditable], [data-chip], .only');
    for (const e of document.querySelectorAll('body *')) {
      if (!shown(e)) continue;
      for (const name of ['aria-label', 'title', 'placeholder', 'alt']) {
        const s = e.getAttribute(name)?.trim();
        if (s && !isData(e) && !names.has(s) && isEnglish(s)) found.add(`English: ${name} “${s}” (${where(e)})`);
      }
      const own = [...e.childNodes].filter((n) => n.nodeType === Node.TEXT_NODE && n.textContent!.trim());
      if (own.length === 0) continue;
      for (const n of own) { const s = n.textContent!.trim(); if (!isData(e) && !names.has(s) && isEnglish(s)) found.add(`English: “${s}” (${where(e)})`); }
      if (e.closest('.visually-hidden, iframe, [role=row], .drag-ghost') || e.querySelector(':scope > .visually-hidden')) continue;
      const style = getComputedStyle(e), box = e.getBoundingClientRect();
      if (box.width < 2 || box.height < 2) continue;
      // Its own box is too small, and nothing shows that there is more.
      if (/hidden|clip/.test(style.overflowX) && style.textOverflow !== 'ellipsis' && style.webkitLineClamp === 'none' && e.scrollWidth > e.clientWidth + 1) found.add(`cut off: “${e.textContent!.trim().slice(0, 50)}” (${where(e)})`);
      // It reaches out of the button or the window it belongs to.
      const range = document.createRange(); range.selectNodeContents(e);
      const text = range.getBoundingClientRect();
      const button = e.closest('button, [role=tab], select, dialog, header');
      const bounds = button?.getBoundingClientRect();
      if (style.textOverflow !== 'ellipsis' && !e.closest('.ellipsis') && bounds && (text.right > bounds.right + 2 || text.left < bounds.left - 2)) found.add(`sticks out: “${e.textContent!.trim().slice(0, 50)}” (${where(e)} in ${button!.localName})`);
      let clip: Element | null = e.parentElement, scrolls = false;
      while (clip && !scrolls) { scrolls = /auto|scroll/.test(getComputedStyle(clip).overflowX); clip = clip.parentElement; }
      if (!scrolls && style.textOverflow !== 'ellipsis' && !e.closest('.ellipsis') && (text.right > innerWidth + 1 || text.left < -1)) found.add(`outside of the window: “${e.textContent!.trim().slice(0, 50)}” (${where(e)})`);
    }
    if (document.documentElement.scrollWidth > innerWidth + 1) found.add(`the page is ${document.documentElement.scrollWidth - innerWidth}px too wide`);
    return [...found];
  }, [plain, patterns] as const);
}
const check = async (page: Page, place: string) => {
  const found = await flaws(page);
  expect.soft(process.env.TAGS ? found.filter((f) => !f.startsWith('English')) : found, place).toEqual([]);
};
const settle = (page: Page) => page.waitForTimeout(250);

const settings = ['general', 'accounts', 'labels', 'filters', 'compose', 'contacts', 'notifications', 'security', 'shortcuts', 'about'];
const lists = ['#/starred', '#/snoozed', '#/scheduled', '#/sent', '#/drafts', '#/outbox', '#/junk', '#/trash', '#/everything', '#/search/nothing%20at%20all'];

// `TAGS=de,ar` walks through real languages. Some of their words are the same as in English, which is no flaw.
const tags = process.env.TAGS?.split(',') ?? ['qps', 'qps-rtl'];
for (const tag of tags) {
  test.describe(tag, () => {
    let open: (at: string) => Promise<void>;
    test.beforeEach(async ({ page }) => { open = await speak(page, tag); });
    test.setTimeout(240_000);

    test('lists and conversations', async ({ page }) => {
      await open('?still');
      await expect(page.getByRole('row').first()).toBeVisible();
      await expect(page.locator('html')).toHaveAttribute('dir', /^(qps-rtl|ar)$/.test(tag) ? 'rtl' : 'ltr');
      await check(page, 'inbox');
      for (const at of lists) { await open(`?still${at}`); await expect(page.locator('main')).toBeVisible(); await settle(page); await check(page, at); }
      await open('?still');
      const rows = page.getByRole('row');
      for (const i of [0, 1, 2, 4, 6]) { await rows.nth(i).click(); await expect(page.getByRole('row').first()).toBeHidden(); await settle(page); await check(page, `conversation ${i}`); await page.goBack(); await expect(rows.first()).toBeVisible(); }
    });

    test('settings', async ({ page }) => {
      for (const s of settings) { await open(`?still#/settings/${s}`); await expect(page.locator('h1, h2').first()).toBeVisible(); await settle(page); await check(page, s); }
    });

    test('the calendar', async ({ page }) => {
      for (const mode of ['day', 'week', 'month', 'agenda']) { await open(`?still#/calendar/${mode}`); await expect(page.locator('main [data-event]').first()).toBeVisible(); await settle(page); await check(page, mode); }
      await page.locator('main [data-event]').first().click();
      await settle(page);
      await check(page, 'an event');
      await page.keyboard.press('Escape');
      await page.keyboard.press('c');
      await expect(page.locator('dialog[open]')).toBeVisible();
      await page.locator('dialog[open] select').first().selectOption({ index: 3 });
      await page.locator('dialog[open] summary').click();
      await settle(page);
      await check(page, 'a new event');
    });

    test('writing, menus and help', async ({ page }) => {
      await open('?still');
      await expect(page.getByRole('row').first()).toBeVisible();
      await page.keyboard.press('Shift+?');
      await expect(page.locator('dialog[open]')).toBeVisible();
      await check(page, 'keyboard help');
      await page.keyboard.press('Escape');
      await page.keyboard.press('Control+k');
      await expect(page.locator('dialog[open]')).toBeVisible();
      await check(page, 'commands');
      await page.keyboard.press('Escape');
      await page.getByRole('row').nth(2).click({ button: 'right' });
      await expect(page.getByRole('menu')).toBeVisible();
      await check(page, 'menu of a conversation');
      await page.keyboard.press('Escape');
      await page.keyboard.press('c');
      const window = page.locator('[data-composer]');
      await expect(window).toBeVisible();
      await settle(page);
      await check(page, 'composer');
      await page.keyboard.type('nobody@');
      await page.keyboard.press('Enter');
      await settle(page);
      await check(page, 'composer with a mistake');
    });

    test('the way in', async ({ page }) => {
      for (const at of ['?still&empty', '?still#/add-account', '?still&store=locked', '?still&store=needs_passphrase', '?still&store=key_missing', '?still&store=damaged']) { await open(at); await settle(page); await check(page, at); }
    });

    test('Proton Mail through its own program', async ({ page }) => {
      await open('?still#/add-account');
      await page.evaluate(() => window.demo.bridge({ running: false }));
      await page.locator('main section .way').last().click();
      await expect(page.locator('main .buttons .primary')).toBeVisible();
      await check(page, 'not running');
      await page.locator('main .buttons .quiet').click();
      await check(page, 'other ports');
      await page.evaluate(() => window.demo.bridge({ running: true }));
      await page.locator('main .there .link').click({ timeout: 20_000 });
      await check(page, 'running');
    });

    test('a narrow window', async ({ page }) => {
      await page.setViewportSize({ width: 560, height: 700 });
      await open('?still');
      await expect(page.getByRole('row').first()).toBeVisible();
      await check(page, 'inbox');
      for (const s of ['general', 'accounts', 'filters', 'security']) { await open(`?still#/settings/${s}`); await settle(page); await check(page, s); }
    });
  });
}

const middle = async (at: Locator) => { const b = (await at.boundingBox())!; return b.x + b.width / 2; };
test('from right to left, everything stands on the other side', async ({ page }) => {
  const open = await speak(page, 'qps-rtl');
  await open('?still');
  await expect(page.getByRole('row').first()).toBeVisible();
  expect(await middle(page.locator('aside'))).toBeGreaterThan(640);
  expect(await middle(page.locator('main'))).toBeLessThan(640);
});

test('another language is there at once, without a restart', async ({ page }) => {
  await go(page, '?still#/settings/general');
  const heading = page.locator('h1, h2').first();
  const before = await heading.innerText();
  const settings = (await rpc(page, 'app.bootstrap', null as never)).settings;
  await rpc(page, 'settings.set', { ...settings, language: 'qps' });
  await expect(heading).toHaveText(/^\[.*\]$/);
  await rpc(page, 'settings.set', settings);
  await expect(heading).toHaveText(before);
});
