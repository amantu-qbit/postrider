// What lies on top of what: messages at the edge, menus and dialogs. While a dialog is open, the browser
// puts everything outside of it out of reach.
import type { Page } from '@playwright/test';
import { compose } from './composer';
import { expect, fail, open, row, test } from './demo';

const toast = (page: Page) => page.locator('.toast');
/** What the server refuses afterwards is told whatever is on screen. */
const refused = (page: Page, message = 'There is no connection.') => page.evaluate((message) => window.demo.emit({ type: 'action_failed', account_id: 1, action: { type: 'archive' }, thread_ids: [1], error: { kind: 'network', message } }), message);

test('a message can be reached while a dialog is open, with the pointer and with the keyboard', async ({ mail }) => {
  await open(mail, '?still#/settings/contacts');
  await mail.getByRole('button', { name: 'New contact' }).click();
  const dialog = mail.getByRole('dialog');
  await dialog.getByRole('textbox', { name: 'Name', exact: true }).fill('Zelda Quist');
  await refused(mail);
  await expect(toast(mail)).toContainText('There is no connection.');
  await toast(mail).getByRole('button', { name: 'Dismiss' }).click();
  await expect(toast(mail)).toHaveCount(0);
  await expect(dialog.getByRole('textbox', { name: 'Name', exact: true })).toBeFocused();

  await refused(mail);
  const dismiss = toast(mail).getByRole('button', { name: 'Dismiss' });
  await expect(dismiss).toBeVisible();
  for (let i = 0; i < 30 && !(await dismiss.evaluate((b) => b === document.activeElement)); i++) await mail.keyboard.press('Tab');
  await expect(dismiss).toBeFocused();
  await mail.keyboard.press('Enter');
  await expect(toast(mail)).toHaveCount(0);
  // The keyboard goes back into the form, which is as it was.
  await expect(dialog.locator(':focus')).toHaveCount(1);
  await expect(dialog.getByRole('textbox', { name: 'Name', exact: true })).toHaveValue('Zelda Quist');
});

test('what can be undone can still be undone from within a dialog, and after it', async ({ mail }) => {
  await open(mail, '?still#/settings/filters');
  const remove = async () => {
    await mail.getByRole('button', { name: 'More for Code review mail' }).click();
    await mail.getByRole('menuitem', { name: 'Delete' }).click();
    await expect(mail.getByRole('switch', { name: 'Use Code review mail' })).toHaveCount(0);
  };
  await remove();
  await mail.keyboard.press('?');
  await expect(mail.getByRole('dialog', { name: 'Keyboard shortcuts' })).toBeVisible();
  await toast(mail).getByRole('button', { name: 'Undo' }).click();
  await expect(mail.getByRole('dialog')).toHaveCount(1);
  await expect(toast(mail)).toContainText('is back');
  await mail.keyboard.press('Escape');
  await expect(mail.getByRole('dialog')).toHaveCount(0);
  await expect(mail.getByRole('switch', { name: 'Use Code review mail' })).toHaveCount(1);

  await remove();
  await mail.keyboard.press('?');
  await expect(mail.getByRole('dialog', { name: 'Keyboard shortcuts' })).toBeVisible();
  await mail.keyboard.press('Escape');
  await toast(mail).getByRole('button', { name: 'Undo' }).click();
  await expect(mail.getByRole('switch', { name: 'Use Code review mail' })).toHaveCount(1);
});

test('a message does not go away under the pointer, nor with the keyboard in it', async ({ mail }) => {
  await mail.clock.install();
  await open(mail, '?still#/settings/general');
  const show = async () => {
    await fail(mail, 'settings.set');
    await mail.getByRole('switch', { name: 'Group messages into conversations' }).click();
    await expect(toast(mail)).toBeVisible();
  };
  await show();
  await toast(mail).hover();
  await mail.clock.runFor(60_000);
  await expect(toast(mail)).toBeVisible();
  await mail.mouse.move(700, 8);
  await mail.clock.runFor(1500);
  await expect(toast(mail)).toHaveCount(0);

  await show();
  await toast(mail).getByRole('button', { name: 'Dismiss' }).focus();
  await mail.clock.runFor(60_000);
  await expect(toast(mail)).toBeVisible();
  await mail.getByRole('switch', { name: 'Group messages into conversations' }).focus();
  await mail.clock.runFor(1500);
  await expect(toast(mail)).toHaveCount(0);
});

test('an open dialog has the keyboard to itself, also while its button is at work', async ({ mail }) => {
  await open(mail, '?still#/settings/security');
  await mail.getByRole('list', { name: 'Keys of others' }).getByRole('button').first().click();
  const dialog = mail.getByRole('dialog');
  const copy = dialog.getByRole('button', { name: 'Copy public key' });
  await mail.evaluate(() => window.demo.hold('keys.export'));
  await copy.click();
  // It cannot be pressed now, so the browser has put the focus nowhere.
  await expect(copy).toBeDisabled();
  await mail.keyboard.press('g');
  await mail.keyboard.press('i');
  await expect(dialog).toBeVisible();
  await expect(mail).toHaveURL(/#\/settings\/security$/);
  await mail.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);
  await expect(mail).toHaveURL(/#\/settings\/security$/);
});

test('Escape closes the original of a message, and leaves the conversation open', async ({ mail }) => {
  await open(mail, '?still#/inbox');
  await mail.getByRole('row').filter({ hasText: 'Three books are due on Friday' }).click();
  const message = mail.getByRole('article');
  await message.getByRole('button', { name: 'More' }).click();
  await mail.getByRole('menuitem', { name: 'Show original' }).click();
  await expect(mail.getByRole('dialog', { name: 'Original message' }).locator('pre')).toBeFocused();
  await mail.keyboard.press('Escape');
  await expect(mail.getByRole('dialog')).toHaveCount(0);
  await expect(message).toBeVisible();
});

for (const address of ['?still&full#/settings/general', '?still&full#/settings/contacts', '?still&full#/inbox', '?empty']) {
  test(`the window itself never scrolls (${address})`, async ({ mail }) => {
    await mail.setViewportSize({ width: 760, height: 480 });
    await open(mail, address);
    await expect(mail.locator('.scroll').first()).toBeAttached();
    expect(await mail.evaluate(() => [document.documentElement.scrollHeight - innerHeight, document.documentElement.scrollWidth - innerWidth])).toEqual([0, 0]);
  });
}

test('a change that is refused is not shown as made, whatever it is chosen with', async ({ mail }) => {
  await open(mail, '?still#/settings/general');
  await expect(mail.getByRole('switch', { name: 'Group messages into conversations' })).toBeVisible();
  const state = () => mail.getByRole('main').evaluate((main) => [...main.querySelectorAll<HTMLInputElement | HTMLSelectElement>('input, select')].map((e) => (e instanceof HTMLSelectElement ? e.value : e.checked)));
  const before = await state();
  const failed = async (work: () => Promise<unknown>) => {
    await fail(mail, 'settings.set');
    await work();
    await expect(toast(mail).first()).toContainText('There is no connection.');
    await toast(mail).first().getByRole('button', { name: 'Dismiss' }).click();
    await expect(toast(mail)).toHaveCount(0);
    expect(await state()).toEqual(before);
  };
  await failed(() => mail.getByRole('switch', { name: 'Group messages into conversations' }).click());
  await failed(() => mail.getByRole('radiogroup', { name: 'Density' }).getByText('Compact').click());
  await failed(() => mail.getByLabel('Mark as read').selectOption('After 10 seconds'));
  await mail.getByRole('navigation', { name: 'Settings' }).getByRole('button', { name: 'Notifications' }).click();
  await expect(mail.getByRole('radio', { name: 'All new mail' })).toBeVisible();
  const other = await state();
  await fail(mail, 'settings.set');
  await mail.getByRole('radio', { name: 'Nothing' }).click();
  await expect(toast(mail)).toContainText('There is no connection.');
  expect(await state()).toEqual(other);
});

test.describe('a message does not lie on what somebody needs who is writing', () => {
  const LONG = 'imap.tidewater.example did not take the change, because the folder it was meant for is not there any more.';
  /** What can be pressed or filled in and lies under one of them. If there is none any more, nothing can be said. */
  const covered = (page: Page) => page.evaluate(() => (document.querySelector('.toast') ? [...document.querySelectorAll('[data-composer] :is(button, input)')] : [document.body]).filter((e) => {
    const r = e.getBoundingClientRect();
    const corners = [[r.left + 2, r.top + 2], [r.right - 2, r.top + 2], [r.left + 2, r.bottom - 2], [r.right - 2, r.bottom - 2]] as const;
    return e === document.body || (r.width > 4 && e.checkVisibility({ visibilityProperty: true }) && corners.some(([x, y]) => document.elementFromPoint(x, y)?.closest('.toast')));
  }).map((e) => (e === document.body ? 'no message is shown' : (e.getAttribute('aria-label') ?? e.textContent))));
  /** From the lower edge of the window, once it has come up. */
  const distance = (page: Page) => toast(page).last().evaluate((t) => Math.round(innerHeight - t.getBoundingClientRect().bottom));
  const dismiss = (page: Page) => toast(page).getByRole('button', { name: 'Dismiss' });

  for (const [width, height] of [[1280, 800], [900, 600], [600, 700], [390, 760]] as const) {
    for (const [kind, text] of [['short', undefined], ['long', LONG]] as const) {
      test(`at ${width} x ${height}, ${kind}`, async ({ mail }) => {
        const show = async () => {
          if (await dismiss(mail).count()) await dismiss(mail).click();
          await refused(mail, text);
          await expect(toast(mail)).toBeVisible();
        };
        await mail.setViewportSize({ width, height });
        await open(mail, '?still#/inbox');
        await row(mail, 'Saturday?').click();
        await expect(mail.locator('article iframe').last()).toBeVisible();
        // It is there before the answer, and has to make room for it.
        await show();
        await expect.poll(() => distance(mail)).toBe(20);
        await mail.keyboard.press('r');
        await expect(mail.locator('[data-composer]')).toBeVisible();
        await expect.poll(() => covered(mail)).toEqual([]);
        // The answer is there before it, so it has its place from the start.
        await show();
        expect(await covered(mail)).toEqual([]);
        // It stays as long as it has the keyboard.
        await dismiss(mail).focus();
        const pane = mail.locator('.scroll', { has: mail.locator('[data-composer]') }).first();
        for (const by of [-60, 400, -150]) {
          await pane.evaluate((e, by) => e.scrollBy(0, by), by);
          await expect.poll(() => covered(mail)).toEqual([]);
        }

        await open(mail, '?still#/inbox');
        const w = await compose(mail);
        await show();
        // The window may still be on its way up.
        await expect.poll(() => covered(mail)).toEqual([]);
        await w.getByRole('button', { name: 'Large window' }).click();
        await expect.poll(() => covered(mail)).toEqual([]);
        // With nothing to keep clear of, it is where it always is.
        await w.getByRole('button', { name: 'Save and close' }).click();
        await expect(mail.locator('[data-composer]')).toHaveCount(0);
        await show();
        await expect.poll(() => distance(mail)).toBe(20);
      });
    }
  }
});
