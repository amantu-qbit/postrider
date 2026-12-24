// The key for undo, pressed before the engine has answered. However often, it is about what was done last then, and not
// about what was done before that. The engine answers late here at any speed of the other tests.
import type { Page } from '@playwright/test';
import { arrive, calls, compose, drop, hold, SCAN, send, sent, subject, text, to, toast, windows } from './composer';
import { expect, fail, open, row, test } from './demo';

/** Keys that follow each other faster than anybody could answer. */
const press = (page: Page, ...keys: string[]) => page.evaluate((keys) => {
  for (const name of keys) {
    const key = name.replace('Control+', '');
    (document.activeElement ?? document.body).dispatchEvent(new KeyboardEvent('keydown', { key, ctrlKey: key !== name, bubbles: true, cancelable: true }));
  }
}, keys);
const subjects = (page: Page) => page.getByRole('row').locator('.subject').allTextContents();
const undone = (page: Page) => calls(page, 'actions.undo');
const EARLIER = 'Harbour chart, second proof';
/** The inbox, where something was archived before that could still be taken back. */
async function inbox(page: Page): Promise<void> {
  await open(page, '?still&slow#/inbox');
  await row(page, EARLIER).getByRole('checkbox').click();
  await page.keyboard.press('e');
  await expect(toast(page)).toContainText('archived');
  await expect(page.getByRole('row').filter({ hasText: EARLIER })).toHaveCount(0);
}
/** That one is not taken back, also not a moment later. */
async function earlierStays(page: Page): Promise<void> {
  await page.waitForTimeout(600);
  expect(await undone(page)).toEqual([]);
}

test('the next key is about what has come back, unless the user has gone on', async ({ mail }) => {
  await inbox(mail);
  await mail.keyboard.press('j');
  const at = mail.locator('.row.current .subject');
  const [first, , second] = [await at.textContent(), await mail.keyboard.press('j'), await at.textContent()];
  await mail.keyboard.press('k');
  await mail.keyboard.press('e');
  await expect(at).toHaveText(second!);
  await mail.keyboard.press('z');
  await expect(at).toHaveText(first!);
  await mail.keyboard.press('e');
  await expect(at).toHaveText(second!);
  await mail.keyboard.press('j');
  const third = await at.textContent();
  await mail.keyboard.press('z');
  await expect(row(mail, first!)).toBeVisible();
  await expect(at).toHaveText(third!);
});

test('an archived conversation is back in its place, and the one before it is not', async ({ mail }) => {
  await inbox(mail);
  const before = await subjects(mail);
  await mail.keyboard.press('j');
  const current = await mail.locator('.row.current .subject').textContent();
  await press(mail, 'e', 'z', 'z', 'z');
  await expect.poll(() => undone(mail)).toHaveLength(1);
  await mail.waitForTimeout(600);
  expect(await subjects(mail)).toEqual(before);
  await expect(row(mail, current!)).toBeVisible();
  // The keyboard is on it again, and not on its neighbour.
  await expect(mail.locator('.row.current .subject')).toHaveText(current!);
  expect(await undone(mail)).toHaveLength(1);
  // Whoever presses it now has seen that, and means the one before.
  await mail.keyboard.press('z');
  await expect(row(mail, EARLIER)).toBeVisible();
  expect(await undone(mail)).toHaveLength(2);
  await mail.keyboard.press('z');
  await expect(toast(mail).filter({ hasText: 'Nothing to undo' })).toBeVisible();
  expect(await undone(mail)).toHaveLength(2);
});

test('so is an open one, which stays open', async ({ mail }) => {
  await inbox(mail);
  await row(mail, 'Saturday?').click();
  await expect(mail.getByRole('heading', { level: 1, name: 'Saturday?' })).toBeVisible();
  await press(mail, 'e', 'z');
  await expect.poll(() => undone(mail)).toHaveLength(1);
  await mail.waitForTimeout(600);
  await expect(mail.getByRole('heading', { level: 1, name: 'Saturday?' })).toBeVisible();
  await mail.keyboard.press('u');
  await expect(row(mail, 'Saturday?')).toBeVisible();
});

test('so is one that was snoozed', async ({ mail }) => {
  await inbox(mail);
  const before = await subjects(mail);
  await row(mail, 'Saturday?').getByRole('checkbox').click();
  await mail.keyboard.press('b');
  await expect(mail.getByRole('menuitem').first()).toBeVisible();
  await mail.evaluate(() => {
    document.querySelector<HTMLElement>('[role=menuitem]')!.click();
    document.body.dispatchEvent(new KeyboardEvent('keydown', { key: 'z', bubbles: true, cancelable: true }));
  });
  await expect.poll(() => undone(mail)).toHaveLength(1);
  await mail.waitForTimeout(600);
  expect(await subjects(mail)).toEqual(before);
  expect((await calls<{ action: { type: string } }>(mail, 'actions.apply')).at(-1)?.action.type).toBe('snooze');
});

test('an action that fails is not undone, and neither is the one before', async ({ mail }) => {
  await inbox(mail);
  const before = await subjects(mail);
  await fail(mail, 'actions.apply');
  await mail.keyboard.press('j');
  await press(mail, 'e', 'z', 'z');
  await expect(toast(mail).filter({ hasText: 'There is no connection.' })).toBeVisible();
  await mail.waitForTimeout(600);
  expect(await subjects(mail)).toEqual(before);
  expect(await undone(mail)).toEqual([]);
});

test.describe('a message', () => {
  const written = async (page: Page) => {
    const w = await compose(page);
    await to(w).fill('hanna@weiss-druck.example');
    await subject(w).fill('Too early');
    await text(w).click();
    await page.keyboard.type('Every single word');
    return w;
  };

  test('that was not handed over yet stays, with its last words', async ({ mail }) => {
    await inbox(mail);
    const w = await written(mail);
    await press(mail, 'Control+Enter', 'Control+z', 'Control+z');
    await mail.waitForTimeout(600);
    await expect(text(w)).toHaveText('Every single word');
    await expect(send(w)).toBeEnabled();
    expect(await sent(mail)).toEqual([]);
    await expect(toast(mail).filter({ hasText: /Send|Sent/ })).toHaveCount(0);
    // The text has its own undo again, and the message can go.
    await mail.keyboard.press('Control+z');
    await expect(text(w)).not.toHaveText('Every single word');
    await press(mail, 'Control+Enter', 'Control+z', 'Control+Enter');
    await expect(windows(mail)).toHaveCount(0);
    expect(await sent(mail)).toHaveLength(1);
    await earlierStays(mail);
  });

  test('that is being handed over opens again as it was', async ({ mail }) => {
    await inbox(mail);
    await written(mail);
    await mail.evaluate(() => window.demo.hold('compose.send'));
    await mail.keyboard.press('Control+Enter');
    await expect.poll(() => sent(mail)).toHaveLength(1);
    await mail.keyboard.press('Control+z');
    await mail.keyboard.press('z');
    await mail.evaluate(() => window.demo.release('compose.send'));
    await expect.poll(() => calls(mail, 'outbox.cancel')).toHaveLength(1);
    await expect(text(windows(mail))).toHaveText('Every single word');
    await expect(subject(windows(mail))).toHaveValue('Too early');
    await expect(text(windows(mail))).toBeFocused();
    await expect(toast(mail).filter({ hasText: 'Sending' })).toHaveCount(0);
    await earlierStays(mail);
  });

  test('that waits for a file is stopped, unless somebody goes on writing', async ({ mail }) => {
    await inbox(mail);
    const w = await written(mail);
    await hold(mail);
    await drop(w, [SCAN]);
    await text(w).click();
    await mail.keyboard.press('Control+Enter');
    await expect(w.getByText('Waiting for 1 file…')).toBeVisible();
    await mail.keyboard.press('Control+End');
    await mail.keyboard.type('!');
    await expect(text(w)).toHaveText('Every single word!');
    await mail.keyboard.press('Control+z');
    await expect(text(w)).not.toHaveText('Every single word!');
    await expect(w.getByText('Waiting for 1 file…')).toBeVisible();
    await w.getByRole('button', { name: 'Stop', exact: true }).click();
    await expect(send(w)).toBeVisible();
    await text(w).click();
    await press(mail, 'Control+Enter');
    await expect(w.getByText('Waiting for 1 file…')).toBeVisible();
    await mail.keyboard.press('Control+z');
    await expect(send(w)).toBeVisible();
    await arrive(mail);
    await expect(w.getByRole('button', { name: 'Remove scan.pdf' })).toBeVisible();
    await mail.waitForTimeout(600);
    expect(await sent(mail)).toEqual([]);
    expect(await undone(mail)).toEqual([]);
    await expect(windows(mail)).toHaveCount(1);
  });

  test('that is thrown away opens again if it is not gone yet', async ({ mail }) => {
    await inbox(mail);
    await mail.evaluate(() => window.demo.hold('drafts.save'));
    await written(mail);
    await mail.keyboard.press('Control+Shift+d');
    await expect(windows(mail)).toHaveCount(0);
    await mail.keyboard.press('Control+z');
    await mail.evaluate(() => window.demo.release('drafts.save'));
    await expect(text(windows(mail))).toHaveText('Every single word');
    await expect(text(windows(mail))).toBeFocused();
    await mail.waitForTimeout(600);
    expect(await calls(mail, 'drafts.discard')).toEqual([]);
    expect(await undone(mail)).toEqual([]);
  });
});

test.describe('in the settings', () => {
  const settings = async (page: Page, name: string) => {
    await page.getByRole('button', { name: 'Settings' }).click();
    await page.getByRole('navigation', { name: 'Settings' }).getByRole('button', { name }).click();
  };
  const button = (page: Page, name: string) => page.getByRole('button', { name, exact: true });

  test('a filter comes back', async ({ mail }) => {
    await inbox(mail);
    await settings(mail, 'Filters');
    await button(mail, 'More for Code review mail').click();
    await mail.getByRole('menuitem', { name: 'Delete' }).click();
    await mail.keyboard.press('Control+z');
    await expect(mail.getByText('Filter “Code review mail” is back')).toBeVisible();
    await expect(button(mail, 'More for Code review mail')).toBeVisible();
    await earlierStays(mail);
  });

  test('a template comes back', async ({ mail }) => {
    await inbox(mail);
    await settings(mail, 'Writing');
    await button(mail, 'Delete Proof approved').click();
    await mail.keyboard.press('Control+z');
    await expect(mail.getByText('Template “Proof approved” is back')).toBeVisible();
    await expect(button(mail, 'Delete Proof approved')).toBeVisible();
    await earlierStays(mail);
  });

  test('a contact comes back', async ({ mail }) => {
    await inbox(mail);
    await settings(mail, 'Contacts');
    await expect(row(mail, 'Dana Whitlock')).toBeVisible();
    await row(mail, 'Dana Whitlock').click({ button: 'right' });
    await mail.getByRole('menuitem', { name: 'Delete' }).click();
    await mail.keyboard.press('Control+z');
    await expect(mail.getByText('Dana Whitlock is back in your contacts')).toBeVisible();
    await expect(row(mail, 'Dana Whitlock')).toBeVisible();
    await earlierStays(mail);
  });

  test('a label does not, and nothing else does in its place', async ({ mail }) => {
    await inbox(mail);
    await settings(mail, 'Labels and folders');
    await button(mail, 'More for Contracts').click();
    await mail.getByRole('menuitem', { name: 'Delete' }).click();
    await mail.getByRole('dialog').getByRole('button', { name: 'Delete label' }).click();
    await mail.keyboard.press('Control+z');
    await expect(toast(mail).filter({ hasText: 'Nothing to undo' })).toBeVisible();
    await earlierStays(mail);
  });
});
